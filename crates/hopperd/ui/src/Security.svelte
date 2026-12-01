<script>
  import { onMount } from 'svelte';
  import { ShieldCheck, KeyRound, ScrollText, Plus, Trash2, Copy, Lock } from '@lucide/svelte';

  let { own = false } = $props();
  let pwCur = $state('');
  let pwNew = $state('');
  let pwNew2 = $state('');

  async function changePassword() {
    if (pwNew !== pwNew2) return say("The new passwords don't match.", true);
    try {
      await post('/auth/password', { current: pwCur, new: pwNew });
      pwCur = pwNew = pwNew2 = '';
      say('Password changed.');
    } catch (e) {
      say(e.message, true);
    }
  }
  import { api, post, del } from './lib/api.js';
  import { live } from './lib/live.svelte.js';
  import { say } from './lib/toast.svelte.js';
  import { confirmIt } from './lib/dialog.svelte.js';
  import { roleLabel } from './lib/me.svelte.js';
  import ServerScope from './lib/ServerScope.svelte';
  import { scopeText } from './lib/scope.js';

  let twofa = $state(null);
  let setup = $state(null);
  let code = $state('');
  let offPassword = $state('');
  let offCode = $state('');
  let tokens = $state([]);
  let made = $state(null);
  let tName = $state('');
  let tRead = $state(true);
  let tDays = $state('');
  let tServers = $state([]);
  let audit = $state([]);
  // The audit log's node filter ('' is everything).
  let auditNode = $state('');

  async function load() {
    try {
      twofa = await api('/auth/2fa');
      if (own) return;
      tokens = await api('/tokens');
      await loadAudit();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function loadAudit() {
    audit = await api(auditNode ? `/audit?limit=60&node=${encodeURIComponent(auditNode)}` : '/audit?limit=60');
  }

  async function pickAuditNode(id) {
    auditNode = id;
    try {
      await loadAudit();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function begin() {
    try {
      setup = await post('/auth/2fa/begin');
      code = '';
    } catch (e) {
      say(e.message, true);
    }
  }

  async function enable() {
    try {
      await post('/auth/2fa/enable', { code });
      setup = null;
      say('Two-factor sign-in is on.');
      load();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function disable() {
    try {
      await post('/auth/2fa/disable', { password: offPassword, code: offCode });
      offPassword = offCode = '';
      say('Two-factor sign-in is off.');
      load();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function makeToken() {
    try {
      made = await post('/tokens', {
        name: tName, read_only: tRead, servers: tServers, days: tDays ? Number(tDays) : null,
      });
      tName = '';
      tServers = [];
      load();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function revoke(t) {
    if (!(await confirmIt(`Revoke "${t.name}"?`, { body: 'Anything using it stops working.', ok: 'Revoke', danger: true }))) return;
    try {
      await del(`/tokens/${t.id}`);
      load();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function copyToken() {
    try {
      await navigator.clipboard.writeText(made.token);
      say('Copied');
    } catch {
      say("Can't copy here: select it and copy it by hand.", true);
    }
  }

  const when = (t) => (t ? new Date(t * 1000).toLocaleString() : 'never');
  const netLabel = { local: 'this PC', lan: 'LAN', tailscale: 'Tailscale', internet: 'internet' };

  onMount(load);
</script>

<div class="card">
  <h3><ShieldCheck size={14} />Two-factor sign-in
    <span class="chip" class:running={twofa?.on}>{twofa?.on ? 'on' : 'off'}</span></h3>
  {#if twofa && !twofa.on && !setup}
    <p class="small subtle">Asks for a 6-digit code from an authenticator app when you sign in. Needed to sign in from the internet.</p>
    <button class="btn pri sm" onclick={begin}>Set it up</button>
  {:else if setup}
    <p class="small subtle">Scan this with your authenticator app (Google Authenticator, Aegis, 1Password…), then type the code it shows.</p>
    <div class="qr">{@html setup.qr_svg}</div>
    <div class="tiny muted mono brk">{setup.secret}</div>
    <div class="row">
      <div class="input grow"><input bind:value={code} inputmode="numeric" maxlength="6" placeholder="123456" autocomplete="one-time-code" onkeydown={(e) => e.key === 'Enter' && code.length === 6 && enable()} /></div>
      <button class="btn pri sm" disabled={code.length !== 6} onclick={enable}>Turn on</button>
      <button class="btn sm ghost" onclick={() => (setup = null)}>Cancel</button>
    </div>
  {:else if twofa?.on}
    <p class="small subtle">To turn it off, enter your password and a current code.</p>
    <div class="row">
      <div class="input grow"><input type="password" bind:value={offPassword} placeholder="Password" /></div>
      <div class="input w"><input bind:value={offCode} inputmode="numeric" maxlength="6" placeholder="Code" /></div>
      <button class="btn bad sm" disabled={!offPassword || offCode.length !== 6} onclick={disable}>Turn off</button>
    </div>
  {/if}
</div>

<div class="card">
  <h3><Lock size={14} />Password</h3>
  <div class="input"><input type="password" bind:value={pwCur} placeholder="Current password" autocomplete="current-password" /></div>
  <div class="row">
    <div class="input grow"><input type="password" bind:value={pwNew} placeholder="New password" autocomplete="new-password" /></div>
    <div class="input grow"><input type="password" bind:value={pwNew2} placeholder="Repeat it" autocomplete="new-password" /></div>
  </div>
  <div class="row"><span class="sp"></span><button class="btn sm" disabled={!pwCur || pwNew.length < 8} onclick={changePassword}>Change password</button></div>
</div>

{#if !own}
<div class="card">
  <h3><KeyRound size={14} />API tokens</h3>
  <p class="small subtle">For scripts and other apps. Send it as <span class="mono">Authorization: Bearer …</span>.</p>
  <p class="tiny muted">AI assistants (MCP): add <span class="mono brk">{location.origin}/api/v1/mcp</span> as an HTTP server with a token. A read-only token lets them look but not start, stop or edit.</p>
  {#if made}
    <div class="made">
      <div class="small">Copy it now; it isn't shown again.</div>
      <div class="row"><span class="mono small brk grow">{made.token}</span>
        <button class="btn sm" onclick={() => copyToken()}><Copy size={13} />Copy</button>
        <button class="btn sm ghost" onclick={() => (made = null)}>Done</button></div>
    </div>
  {/if}
  {#each tokens as t (t.id)}
    <div class="row tk">
      <div class="grow">
        <div>{t.name} <span class="chip">{t.read_only ? 'read only' : 'full'}</span>{#if t.servers.length}<span class="chip">{scopeText(t.servers, live.servers, live.nodes)}</span>{/if}</div>
        <div class="tiny muted">made {when(t.created)} · used {when(t.last_used)}{t.expires ? ` · expires ${when(t.expires)}` : ''}</div>
      </div>
      <button class="btn sm icon ghost" title="Revoke" onclick={() => revoke(t)}><Trash2 size={13} /></button>
    </div>
  {/each}
  <div class="new">
    <div class="row">
      <div class="input grow"><input bind:value={tName} placeholder="Name, e.g. Grafana" /></div>
      <div class="input w"><input type="number" min="1" bind:value={tDays} placeholder="Days" /></div>
    </div>
    <ServerScope bind:value={tServers} />
    <div class="row wrap">
      <label class="small chk"><input type="checkbox" bind:checked={tRead} />Read only</label>
      <span class="sp"></span>
      <button class="btn sm pri" disabled={!tName.trim()} onclick={makeToken}><Plus size={13} />Make token</button>
    </div>
  </div>
</div>

<div class="card wide">
  <h3 class="ah"><ScrollText size={14} />Audit log<span class="sp"></span>
    {#if live.nodes.length}
      <div class="utabs" role="tablist" aria-label="Audit log for">
        <button role="tab" class:tab-sel={!auditNode} aria-selected={!auditNode} onclick={() => pickAuditNode('')}>Everything</button>
        {#each live.nodes as n (n.id)}<button role="tab" class:tab-sel={auditNode === n.id} aria-selected={auditNode === n.id} onclick={() => pickAuditNode(n.id)}>{n.name}</button>{/each}
      </div>
    {/if}
    <button class="btn sm ghost" onclick={load}>Refresh</button></h3>
  <div class="audit">
    <table>
      <tbody>
        {#each audit as e, i (i)}
          <tr class:bad={e.status >= 400}>
            <td class="muted nw">{when(e.at)}</td><td>{e.who}{#if e.role && e.role !== 'owner' && e.role !== 'device' && e.role !== 'token'} <span class="tiny muted">{roleLabel(e.role)}</span>{/if}</td>
            <td><span class="chip" class:acc={e.net === 'internet'} class:ts={e.net === 'tailscale'}>{netLabel[e.net]}</span></td>
            <td class="mono tiny">{e.method} {e.path}{#if e.node}{' '}<span class="chip" title="On node {e.node_name || e.node}">{e.node_name || e.node}</span>{/if}</td><td class="muted">{e.status}</td><td class="muted tiny">{e.ip}{#if e.proxy}{' '}<span title="Came in through the proxy at {e.proxy}">via {e.proxy}</span>{/if}</td>
          </tr>
        {:else}
          <tr><td class="muted small">{auditNode ? 'Nothing on this node yet.' : 'Nothing yet.'}</td></tr>
        {/each}
      </tbody>
    </table>
  </div>
</div>
{/if}

<style>
  .card { display: flex; flex-direction: column; gap: 8px; }
  .card h3 { margin-bottom: 2px; }
  .wide { grid-column: 1 / -1; }
  .qr { width: 200px; height: 200px; background: #fff; border-radius: var(--radius); padding: 6px; }
  .qr :global(svg) { width: 100%; height: 100%; }
  .brk { word-break: break-all; }
  .grow { flex: 1; min-width: 0; }
  .w { width: 90px; }
  .wrap { flex-wrap: wrap; }
  .tk { padding: 6px 0; border-bottom: 1px solid var(--line); }
  .made { border: 1px solid #22c55e55; background: var(--green-dim); border-radius: var(--radius-lg); padding: 10px; display: flex; flex-direction: column; gap: 6px; }
  .new { border-top: 1px solid var(--line); padding-top: 10px; display: flex; flex-direction: column; gap: 8px; }
  .chk { display: flex; gap: 6px; align-items: center; }
  .chk input { accent-color: var(--acc); }
  .audit { max-height: 360px; overflow: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 12px; }
  td { padding: 5px 8px; border-bottom: 1px solid var(--line); }
  tr.bad td { color: var(--red-text); }
  .nw { white-space: nowrap; }
  /* On a phone the node tabs get their own line, so Refresh stays in view. */
  .ah { flex-wrap: wrap; row-gap: 4px; }
  @media (max-width: 600px) { .ah .utabs { order: 3; flex: 1 0 100%; } }
</style>
