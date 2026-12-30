//! Undo and Redo of a sync on a server here, through the real routes: the
//! desktop's sync, its history entries and its undo (`hopper_core`), over
//! TLS with a paired PC's token.

use crate::cross_origin_tests::{OWN, body, call, cookie_login};
use crate::pair_tests::{panel, serve_tls};
use axum::http::StatusCode;
use hopper_core::history::{self, Change};
use hopper_core::hopperd::{Client, Remote, execute_with, panel_root};
use hopper_core::model::SyncOp;
use serde_json::json;
use std::fs;

#[tokio::test(flavor = "multi_thread")]
async fn a_sync_to_a_hopper_server_can_be_undone_and_redone() {
    let (t, ca) = panel();
    let me = cookie_login(&t).await;
    let addr = serve_tls(&t, &ca).await;
    let url = format!("https://127.0.0.1:{}", addr.port());
    let pair_url = url.clone();
    let p = tokio::task::spawn_blocking(move || hopper_core::hopperd::pair_request(&pair_url, "Test PC")).await.unwrap().unwrap();
    let (_, _, b) = call("GET", "/api/v1/pair/pending").origin(OWN).h("cookie", format!("hopperd_session={me}")).h("x-hopperd", "1").send(&t).await;
    let id = body(&b)[0]["id"].as_str().unwrap().to_string();
    let (s, _, _) = call("POST", format!("/api/v1/pair/{id}/answer")).origin(OWN).h("cookie", format!("hopperd_session={me}")).h("x-hopperd", "1").json(json!({ "allow": true })).send(&t).await;
    assert_eq!(s, StatusCode::OK);

    let server_dir = t.dir.join("servers").join("Test Server");
    let pack = t.dir.join("pack");
    let server_id = t.server.clone();
    let ca_pem = ca.pem.clone();
    tokio::task::spawn_blocking(move || {
        let hopper_core::hopperd::PairState::Approved(token) = hopper_core::hopperd::pair_status(&p).unwrap() else { panic!("not paired") };
        let client = Client::new(&url, &token, &ca_pem);
        let remote = Remote { base: url, id: server_id.clone(), ca: ca_pem, panel: "t".into() };
        let root = panel_root("t", "Test Server");

        // The server has an old mod, one to remove and a config; the pack has
        // a newer mod, a new one and its own config.
        for (dir, name, text) in [
            (&server_dir, "mods/alpha-1.jar", "alpha one"),
            (&server_dir, "mods/gone-1.jar", "gone"),
            (&server_dir, "config/a.toml", "theirs"),
            (&pack, "mods/alpha-2.jar", "alpha two"),
            (&pack, "mods/new-1.jar", "new"),
            (&pack, "config/a.toml", "mine"),
        ] {
            fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            fs::write(dir.join(name), text).unwrap();
        }
        let now = || {
            ["mods/alpha-1.jar", "mods/alpha-2.jar", "mods/gone-1.jar", "mods/new-1.jar", "config/a.toml"]
                .map(|f| fs::read_to_string(server_dir.join(f)).unwrap_or_default())
        };
        let before = now();
        assert_eq!(before, ["alpha one", "", "gone", "", "theirs"]);
        let copy = |f: &str| SyncOp::Copy { src: pack.join(f), dst: root.join(f) };
        let ops = vec![
            copy("mods/alpha-2.jar"),
            SyncOp::Retire { path: root.join("mods/alpha-1.jar"), by: root.join("mods/alpha-2.jar") },
            copy("mods/new-1.jar"),
            SyncOp::Delete { path: root.join("mods/gone-1.jar") },
            copy("config/a.toml"),
        ];
        let results = execute_with(&client, ops, &remote, &root, &std::env::temp_dir(), &Default::default(), &|_| {});
        assert!(results.iter().all(|r| r.ok), "{:?}", results.iter().filter_map(|r| r.error.clone()).collect::<Vec<_>>());
        let synced = now();
        assert_eq!(synced, ["", "alpha two", "", "new", "mine"]);

        let mut changes = history::entries(&root, "server", &root, &results);
        assert_eq!(changes.len(), 5);
        let why: Vec<_> = changes.iter().filter_map(Change::blocked).collect();
        assert!(why.is_empty(), "{why:?}");
        // The replaced config has a kept copy; the added mod had nothing.
        assert!(changes[4].backup.is_some() && changes[2].backup.is_none());

        let turn = |c: &mut Change, undo: bool| history::turn_on_server(&client, &server_id, &c.label.clone(), c, undo);
        // Undo goes newest first, redo oldest first; twice round.
        for _ in 0..2 {
            for c in changes.iter_mut().rev() {
                turn(c, true).unwrap();
                assert!(c.undone);
            }
            assert_eq!(now(), before);
            for c in changes.iter_mut() {
                turn(c, false).unwrap();
                assert!(!c.undone);
            }
            assert_eq!(now(), synced);
        }

        // Someone put a removed file back there: Undo leaves theirs alone.
        let gone = server_dir.join("mods/gone-1.jar");
        fs::write(&gone, "someone's").unwrap();
        let e = turn(&mut changes[3], true).unwrap_err().to_string();
        assert!(e.contains("a file with that name"), "{e}");
        assert!(!changes[3].undone);
        assert_eq!(fs::read_to_string(&gone).unwrap(), "someone's");
        fs::remove_file(&gone).unwrap();

        // Someone trashing the same path during a sync: a removal still
        // brings back its own file, as the server names it.
        fs::write(server_dir.join("mods/twice.jar"), "synced away").unwrap();
        let path = root.join("mods/twice.jar");
        let other = std::cell::Cell::new(false);
        let r = execute_with(&client, vec![SyncOp::Delete { path }], &remote, &root, &std::env::temp_dir(), &Default::default(), &|s| {
            if s.op.is_some() && s.ended.is_none() && !other.replace(true) {
                client.trash(&server_id, &["mods/twice.jar".to_string()]).unwrap();
                fs::write(server_dir.join("mods/twice.jar"), "the later one").unwrap();
            }
        });
        assert!(other.get());
        let mut c = history::entries(&root, "server", &root, &r).remove(0);
        turn(&mut c, true).unwrap();
        assert_eq!(fs::read_to_string(server_dir.join("mods/twice.jar")).unwrap(), "the later one");

        // Copying from the server keeps the file it replaced on this PC, so
        // that can be undone too.
        let pull = vec![SyncOp::Copy { src: root.join("config/a.toml"), dst: pack.join("config/a.toml") }];
        fs::write(pack.join("config/a.toml"), "my own").unwrap();
        let pulled = execute_with(&client, pull, &remote, &root, &pack, &Default::default(), &|_| {});
        assert_eq!(fs::read_to_string(pack.join("config/a.toml")).unwrap(), "mine");
        let kept = history::entries(&root, "client", &pack, &pulled).remove(0);
        assert_eq!(fs::read_to_string(kept.backup.unwrap()).unwrap(), "my own");

        // The kept copy emptied out of the server's trash: nothing changes,
        // and the entry isn't marked.
        client.post(&format!("/fs/{server_id}/trash/purge"), json!({ "ids": [] })).unwrap();
        let e = turn(&mut changes[4], true).unwrap_err().to_string();
        assert!(e.contains("cleaned up"), "{e}");
        assert!(!changes[4].undone);
        assert_eq!(now(), synced);
        // An added file someone already deleted there: the same.
        fs::remove_file(server_dir.join("mods/new-1.jar")).unwrap();
        let e = turn(&mut changes[2], true).unwrap_err().to_string();
        assert!(e.contains("isn't on the server"), "{e}");
        assert!(!changes[2].undone);
    })
    .await
    .unwrap();
}
