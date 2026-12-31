// A fake Hermes with made-up chats, for the screenshots. It only answers what they need.
// Run it with `bun screenshots/hermes.js`, and sign in to http://127.0.0.1:18700 as "demo" with "demo".
import { crc32, deflateSync } from "node:zlib";

const now = () => Date.now() / 1000;
const MINUTE = 60, HOUR = 60 * MINUTE, DAY = 24 * HOUR;

const PINNED = ["Ideas for the garden", "Review the pricing page"];

// Title, profile, age, tag, and what Hermes does in it.
const CHATS = [
  ["Faster search", "work", 2 * MINUTE, "doing"],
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
  ["Shop", "work", "/srv/shop", ["Faster search", "Review the pricing page", "Fix the flaky login test"]],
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
  user("Why does the search page take two seconds?"),
  thought("The page asks the database once for each result."),
  tool("terminal", "cargo bench search", "search  2.1 s"),
  reply(`It asks the database for the author of **each result**, so 200 results are 201 questions. One is enough:

\`\`\`rust
let ids = author_ids(&results);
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

// A face as a PNG of 128 by 128 pixels: hair, two eyes and a smile on a plain color.
const face = (back, hair) => {
  const size = 128, lines = Buffer.alloc(size * (1 + size * 3));
  const within = (x, y, cx, cy, r) => (x - cx) ** 2 + (y - cy) ** 2 <= r * r;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const isDark = within(x, y, 49, 68, 6) || within(x, y, 79, 68, 6) || (y > 86 && within(x, y, 64, 78, 20) && !within(x, y, 64, 74, 20));
      const color = isDark ? 0x2b2b33 : within(x, y, 64, 72, 40) ? (y < 52 ? hair : 0xf1c9a5) : within(x, y, 64, 64, 50) ? hair : back;
      lines.writeUIntBE(color, y * (1 + size * 3) + 1 + x * 3, 3);
    }
  }
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]), out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc32(body), body.length + 4);
    return out;
  };
  // 8 bits for each of red, green and blue.
  const head = Buffer.from([0, 0, 0, size, 0, 0, 0, size, 8, 2, 0, 0, 0]);
  const png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", head), chunk("IDAT", deflateSync(lines)),
    chunk("IEND", Buffer.alloc(0))]);
  return `data:image/png;base64,${png.toString("base64")}`;
};

// The agents: profile, name, the age of the last message in their permanent chat, that message, and their face.
const AGENTS = [
  ["personal", "Juno", MINUTE, "Ready for Monday.", face(0x3d7a68, 0x5a3825)],
  ["work", "Moss", 12 * MINUTE, "64 ms, and all tests pass.", face(0xc9803a, 0x26262c)],
  ["research", "Wren", 3 * HOUR, "I saved two new papers.", face(0x6658a6, 0xd9b36a)],
].map(([profile, name, age, preview, photo]) => ({ profile, name, age, preview, photo, chat: `bot-${profile}` }));

// What the one who coordinates was told and did.
const asked = { target: "work", message: "Time the search and test it." };
const TALK = [
  { ...user("Message from 🤖 Wren (@research): I saved two new papers."), at: 3 * HOUR },
  { ...reply("Thanks, I'll show them to the user later."), at: 3 * HOUR },
  { ...user("We show the new search on Monday. Is it ready?"), at: 8 * MINUTE },
  { role: "tool", name: "message_agent", context: asked.target, args: asked, labels: [], tool_call_id: "ask-1", at: 7 * MINUTE,
    content: JSON.stringify({ status: "queued", delivery_id: "d-1", to: "@work", process_id: "proc_1", reply_delivery: "notification" }) },
  { ...reply("I asked Moss to check it. I'll tell you what comes back."), at: 7 * MINUTE },
  { ...user(`[IMPORTANT: Background process proc_1 completed normally (exit code 0).
Command: /srv/hermes/venv/bin/python /srv/hermes/bots/dm_delivery.py --run-delivery live /tmp/dm
Output:
${JSON.stringify({ outcome: "@work answered.", status: "settled", delivery_id: "d-1",
    reply: "The page loads in **64 ms** now, and all tests pass. The login test failed once last week, so I keep an eye on it." })}]`),
    display_kind: "process_complete", display_metadata: { display_text: "Background Process Finished: dm_delivery.py" }, at: 2 * MINUTE },
  { ...reply(`Yes, it is ready for Monday.

- **Speed:** the page loads in 64 ms, down from 2.1 s.
- **Tests:** all of them pass.
- **To watch:** the login test failed once last week. Moss keeps an eye on it.

Shall I write a short note for the team?`), at: MINUTE },
].map(({ at, ...row }, index) => ({ ...row, row_id: index + 1, timestamp: now() - at }));

// A group whose tab is behind that of the chat.
const MEMBERS = ["work", "research", "personal"].map(profile =>
  ({ member_id: profile, profile, handle: profile, target: { kind: "local", profile } }));
const GROUP = { room_id: "demo-group", name: "Shop release", profile: "work", members: MEMBERS, authority_gateway_id: "demo",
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
    ({ session_id, rows: session_id === CHATS[0].id ? ROWS : session_id === AGENTS[0].chat ? TALK : [], next_cursor: null }),
  "session.active_list": ({ profile }) => ({ sessions: CHATS.filter(chat => chat.profile === profile)
    .map(({ id, status }) => ({ id, session_key: id, status })) }),
  "profiles.list": () => ({ profiles: AGENTS.map(({ profile, name, age, preview, chat }) => ({ name: profile, display_name: name,
    has_avatar: true, canonical_session: { id: chat, resolved_id: chat, preview, last_active: now() - age } })) }),
  "profiles.get_asset": ({ name }) => {
    const { photo } = AGENTS.find(agent => agent.profile === name);
    return { found: true, mime: "image/png", size: photo.length, data: photo };
  },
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
