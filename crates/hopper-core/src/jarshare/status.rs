//! The words for who answered a jar the player sent: one line per person in
//! the dialog, one short sentence on the group chip. Names, never ids.

use super::host::{Answer, MemberAnswer};

/// One person's line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub state: Answer,
}

/// The answers with names a player knows: the group's own name for a member
/// first (what the player sees everywhere else), then the one the service has,
/// then "Someone".
pub fn rows(answers: &[MemberAnswer], known: &[(String, String)]) -> Vec<Row> {
    answers
        .iter()
        .map(|a| {
            let own = known.iter().find(|(id, _)| *id == a.id).map(|(_, n)| n.trim()).filter(|n| !n.is_empty());
            let name = own.or(Some(a.name.trim()).filter(|n| !n.is_empty())).unwrap_or("Someone");
            Row { name: name.to_string(), state: a.state }
        })
        .collect()
}

/// What one person's line says in the dialog.
pub fn word(a: Answer) -> &'static str {
    match a {
        Answer::Got => "Got it",
        Answer::Declined => "Said not now",
        Answer::Pending => "Hasn't answered yet",
    }
}

/// Everyone has answered (a jar nobody is left to answer is not "all in").
pub fn all_in(rows: &[Row]) -> bool {
    !rows.is_empty() && rows.iter().all(|r| r.state != Answer::Pending)
}

/// "Ava", "Ava and Kit", "Ava, Kit and Noah", "Ava, Kit and 2 more".
fn names(list: &[&str]) -> String {
    match list {
        [] => String::new(),
        [a] => (*a).to_string(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// The short sentence for the chip: "Ava got it · Noah hasn't answered".
/// Empty when there is nobody to say anything about.
pub fn summary(rows: &[Row]) -> String {
    let of = |s: Answer| -> Vec<&str> { rows.iter().filter(|r| r.state == s).map(|r| r.name.as_str()).collect() };
    let mut parts = Vec::new();
    let got = of(Answer::Got);
    if !got.is_empty() {
        parts.push(format!("{} got it", names(&got)));
    }
    let declined = of(Answer::Declined);
    if !declined.is_empty() {
        parts.push(format!("{} said not now", names(&declined)));
    }
    let pending = of(Answer::Pending);
    if !pending.is_empty() {
        let verb = if pending.len() == 1 { "hasn't" } else { "haven't" };
        parts.push(format!("{} {verb} answered", names(&pending)));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(id: &str, name: &str, state: Answer) -> MemberAnswer {
        MemberAnswer { id: id.into(), name: name.into(), state }
    }

    fn r(name: &str, state: Answer) -> Row {
        Row { name: name.into(), state }
    }

    #[test]
    fn the_three_answers_have_their_words() {
        assert_eq!(word(Answer::Got), "Got it");
        assert_eq!(word(Answer::Declined), "Said not now");
        assert_eq!(word(Answer::Pending), "Hasn't answered yet");
    }

    #[test]
    fn a_player_sees_the_name_they_know_never_an_id() {
        let known = vec![("a1".to_string(), "Ava".to_string()), ("n1".to_string(), "  ".to_string())];
        let got = rows(
            &[a("a1", "ava-the-account", Answer::Got), a("n1", "Noah", Answer::Pending), a("x9", "", Answer::Declined), a("k1", "Kit", Answer::Got)],
            &known,
        );
        let names: Vec<&str> = got.iter().map(|r| r.name.as_str()).collect();
        // The group's name wins; a blank one falls to the service's; no name at all is "Someone".
        assert_eq!(names, ["Ava", "Noah", "Someone", "Kit"]);
        assert!(got.iter().all(|r| !r.name.contains("a1") && !r.name.contains("n1") && !r.name.contains("x9")));
    }

    #[test]
    fn the_chip_says_who_got_it_and_who_has_not_answered() {
        assert_eq!(summary(&[r("Ava", Answer::Got), r("Noah", Answer::Pending)]), "Ava got it · Noah hasn't answered");
        assert_eq!(summary(&[r("Ava", Answer::Got), r("Kit", Answer::Got), r("Noah", Answer::Declined)]), "Ava and Kit got it · Noah said not now");
        assert_eq!(summary(&[r("Ava", Answer::Pending), r("Kit", Answer::Pending)]), "Ava and Kit haven't answered");
        assert_eq!(summary(&[]), "");
    }

    #[test]
    fn a_long_group_is_cut_to_a_count() {
        let many: Vec<Row> = ["Ava", "Kit", "Noah", "Zed", "Mia"].iter().map(|n| r(n, Answer::Got)).collect();
        assert_eq!(summary(&many), "Ava, Kit and 3 more got it");
        let three: Vec<Row> = ["Ava", "Kit", "Noah"].iter().map(|n| r(n, Answer::Pending)).collect();
        assert_eq!(summary(&three), "Ava, Kit and Noah haven't answered");
    }

    #[test]
    fn all_in_needs_someone_and_no_one_waiting() {
        assert!(!all_in(&[]));
        assert!(!all_in(&[r("Ava", Answer::Got), r("Kit", Answer::Pending)]));
        assert!(all_in(&[r("Ava", Answer::Got), r("Kit", Answer::Declined)]));
    }
}
