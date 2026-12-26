// A fake Hermes with made-up chats, for the screenshots. It only answers what they need.
// Run it with `bun screenshots/hermes.js`, and sign in to http://127.0.0.1:18700 as "demo" with "demo".
const now = () => Date.now() / 1000;
const MINUTE = 60, HOUR = 60 * MINUTE, DAY = 24 * HOUR;

const PINNED = ["Ideas for the garden", "Review the pricing page"];

// Title, profile, age, tag, and what Hermes does in it.
const CHATS = [
  ["Speed up the search page", "work", 2 * MINUTE, "doing"],
  ["Weekly report draft", "work", 4 * MINUTE, "doing", "working"],
  ["Book the train to Lisbon", "personal", 9 * MINUTE, "waiting", "waiting"],
  ["Compare electric bikes", "research", 25 * MINUTE],
  ["Clean up old Docker images", "server", 50 * MINUTE, "done"],
  ["Vegetarian dinners for the week", "personal", 2 * HOUR, "ref"],
  ["Why is the nightly backup slow?", "server", 3 * HOUR, "doing"],
  ["Reply to the landlord", "personal", 5 * HOUR, "waiting"],
  ["Summary of the battery papers", "research", 7 * HOUR, "ref"],
  ["Move the blog to static files", "work", 9 * HOUR, "later"],
  ["Renew the TLS certificates", "server", DAY, "done"],
  ["Ideas for the garden", "personal", DAY, "later"],
  ["Review the pricing page", "work", 2 * DAY, "done"],
  ["Learn enough Portuguese to order food", "personal", 2 * DAY],
  ["Which heat pump fits a small house?", "research", 3 * DAY, "later"],
  ["Fix the flaky login test", "work", 4 * DAY, "done"],
  ["Watch disk space on the NAS", "server", 5 * DAY],
  ["Birthday present for Sam", "personal", 6 * DAY, "done"],
  ["Notes from the design meeting", "work", 8 * DAY, "ref"],
  ["History of the metric system", "research", 12 * DAY],
  ["Rename the holiday photos", "personal", 15 * DAY, "done"],
  ["Plan the database upgrade", "server", 20 * DAY, "later"],
].map(([title, profile, age, tag, status], index) =>
  ({ id: `demo-${index}`, title, profile, last_active: now() - age, pinned: PINNED.includes(title), tag, status: status ?? "idle" }));

// Name, profile, folder, and the chats in it.
const PROJECTS = [
  ["Shop", "work", "/srv/shop", ["Speed up the search page", "Review the pricing page", "Fix the flaky login test"]],
  ["Home server", "server", "/srv/home", ["Clean up old Docker images", "Why is the nightly backup slow?", "Renew the TLS certificates",
    "Watch disk space on the NAS"]],
  ["Blog", "work", "/srv/blog", ["Move the blog to static files"]],
];
for (const [, , cwd, titles] of PROJECTS) {
  CHATS.filter(chat => titles.includes(chat.title)).forEach(chat => { chat.cwd = cwd; });
}
const PROFILES = [...new Set(CHATS.map(chat => chat.profile))];

// The results of routines: name, profile, age, how it starts, and whether it is unread.
const RESULTS = [
  ["Morning news", "personal", 3 * MINUTE, "Three things today: the rail strike ends at noon, and rain comes from four o'clock.", true],
  ["Nightly backup check", "server", 40 * MINUTE, "All 14 volumes were saved.", true],
  ["Watch battery papers", "research", 2 * HOUR, "Two new papers on solid electrolytes."],
  ["Weekly report", "work", DAY, "Shipped: the faster search page."],
].map(([job_name, profile, age, preview, unread], index) => ({ profile, session_id: `run-${index}`, job_id: `job-${index}`, job_name,
  delivered_at: now() - age, preview, unread: Boolean(unread), running: false }));

// The routines that they came from, which only have to be there for their icon.
const ROUTINES = RESULTS.map(({ profile, job_id, job_name }) => ({ id: job_id, name: job_name, profile, prompt: "", enabled: true, state: "scheduled",
  schedule: { kind: "cron", expr: "0 7 * * *" }, schedule_display: "0 7 * * *", next_run_at: new Date((now() + 9 * HOUR) * 1000).toISOString(),
  last_run_at: null, last_status: null, deliver: "inbox" }));

const user = text => ({ role: "user", text, row_kind: "message" });
const thought = reasoning => ({ role: "assistant", text: "", reasoning, row_kind: "message" });
const tool = (name, context, output) =>
  ({ role: "tool", name, context, args: {}, tool_call_id: context, content: JSON.stringify({ output, exit_code: 0 }) });
const reply = text => ({ role: "assistant", text, row_kind: "message" });
const ROWS = [
  user("The search page takes two seconds to load. Can you find out why?"),
  thought("The page asks the database once for each result."),
  tool("search_files", "load_author in src/", "src/search.rs:41"),
  tool("terminal", "cargo bench search", "search  2.1 s"),
  reply(`It asks the database for the author of **each result**, so 200 results are 201 questions. One question for all of them is enough:

\`\`\`rust
let ids = results.iter().map(|it| it.author_id).collect();
let authors = db.authors(ids).await?;
\`\`\``),
  user("Nice, do it. And show me the difference."),
  thought("The change is small, so I'll measure it right after."),
  tool("patch", "src/search.rs", "1 file changed"),
  tool("terminal", "cargo bench search", "search  64 ms"),
  reply(`Done, and the tests pass.

| | Before | After |
|---|---|---|
| Questions to the database | 201 | 2 |
| Time to load | 2.1 s | 64 ms |`),
];

// A group whose tab is behind that of the chat.
const MEMBERS = ["work", "research", "personal"].map(profile =>
  ({ member_id: profile, profile, handle: profile, target: { kind: "local", profile } }));
const GROUP = { room_id: "demo-group", name: "Release of the shop", profile: "work", members: MEMBERS, authority_gateway_id: "demo",
  authority_epoch: 1, revision: 1, created_at: now() - DAY, updated_at: now() - HOUR, disbanded_at: null, latest_seq: 0 };

const MODEL = { model: "claude-sonnet-5-6", provider: "anthropic" };
const state = { running: false, last_sequence: 0, replay_epoch: "demo", revision: 1, execution_generation: 0,
  pending: [], prompts: [],
  info: { ...MODEL, usage: { calls: 3, context_used: 84000, context_max: 200000, context_estimated: false, compressions: 0 } } };
const methods = {
  "client.capabilities": () => ({}),
  "gateway.ping": () => ({}),
  "session.resume": ({ session_id }) => ({ ...state, session_id, subscription_id: session_id }),
  "session.detach": () => ({}),
  "session.transcript": ({ session_id }) =>
    ({ session_id, rows: session_id === CHATS[0].id ? ROWS : [], next_cursor: null }),
  "session.active_list": ({ profile }) => ({ sessions: CHATS.filter(chat => chat.profile === profile)
    .map(({ id, status }) => ({ id, session_key: id, status })) }),
  "projects.list": ({ profile }) => ({ active_id: null, projects: PROJECTS.filter(project => project[1] === profile)
    .map(([name, , path]) => ({ id: name, slug: name, name, primary_path: path, archived: false, folders: [{ path }] })) }),
  "inbox.list": ({ profile }) => {
    const items = RESULTS.filter(result => result.profile === profile).map(({ profile, ...item }) => item);
    return { items, unread_count: items.filter(item => item.unread).length };
  },
  "groups.capabilities": () => ({ driver: true, persistent_process: true, authority_gateway_id: "demo", methods: [], features: [],
    max_log_limit: 500, seatable_profiles: PROFILES, room_link: { enabled: false } }),
  "groups.list_all": () => ({ rooms: [GROUP], next_offset: null, unread_profiles: [] }),
  "groups.state": () => ({ room: GROUP, change_events: true, driver_status: { running: true, working: false, blocked: false,
    counts: { running: 0, queued: 0, indeterminate: 0, stopping: 0 }, pending_actions: [], member_activity: [], peer_routes: [] } }),
  "groups.log": () => ({ events: [], cursor: 0, latest_seq: 0, has_more: false, authority: { gateway_id: "demo", epoch: 1 } }),
  "model.options": () => ({ ...MODEL, providers: [
    { slug: "anthropic", name: "Anthropic", authenticated: true, models: ["claude-opus-5-6", "claude-sonnet-5-6"] }] }),
};

const event = type => JSON.stringify({ jsonrpc: "2.0", method: "event", params: { type, payload: {} } });
const routes = {
  "/api/auth/ws-ticket": () => ({ ticket: "demo", ttl_seconds: 30 }),
  "/api/profiles": () => ({ profiles: PROFILES.map((name, index) => ({ name, is_default: !index })) }),
  "/api/plugins/chat-tags/tags": () =>
    ({ tags: Object.fromEntries(CHATS.filter(chat => chat.tag).map(chat => [chat.id, chat.tag])) }),
  "/api/cron/jobs": query => ROUTINES.filter(routine => routine.profile === query.get("profile")),
  "/api/profiles/sessions": () => ({ sessions: CHATS, total: CHATS.length, errors: [] }),
};

Bun.serve({
  hostname: "127.0.0.1",
  port: Number(process.env.PORT ?? 18700),
  async fetch(request, server) {
    const { pathname, searchParams } = new URL(request.url);
    if (pathname === "/auth/password-login") {
      const { username, password } = await request.json();
      const ok = username === "demo" && password === "demo";
      return Response.json({ ok }, { status: ok ? 200 : 401, headers: ok ? { "Set-Cookie": "demo=1; Path=/" } : {} });
    }
    if (pathname === "/api/ws") return server.upgrade(request) ? undefined : new Response("", { status: 400 });
    const route = routes[pathname];
    return route ? Response.json(route(searchParams)) : Response.json({ detail: "Not Found" }, { status: 404 });
  },
  websocket: {
    open(socket) {
      socket.send(event("gateway.ready"));
      // Hermes finishes something in a chat that isn't open.
      setTimeout(() => {
        CHATS[3].last_active = now();
        socket.send(event("sessions.changed"));
      }, 2500);
    },
    message(socket, text) {
      const { id, method, params } = JSON.parse(text);
      const answer = methods[method];
      const error = { code: -32601, message: "The demo can't do this." };
      socket.send(JSON.stringify({ jsonrpc: "2.0", id, ...(answer ? { result: answer(params) } : { error }) }));
    },
  },
});
