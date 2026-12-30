"use strict";
// Shows the chats of the Verso on the computer. Messages wait here while there
// is no connection.

const MORE = 40;
/** Somewhat less than Verso takes. */
const MOST_BYTES = 1000000;
const by = (id) => document.getElementById(id);
const main = by("main");

const kept = {
  get(name, other) {
    try {
      return JSON.parse(localStorage.getItem(name)) ?? other;
    } catch {
      return other;
    }
  },
  set(name, value) {
    try {
      localStorage.setItem(name, JSON.stringify(value));
      return true;
    } catch {
      // Without it, things are only forgotten when the page closes.
      return false;
    }
  },
  /** Returns whether it was there. */
  remove(name) {
    try {
      const there = localStorage.getItem(name) !== null;
      localStorage.removeItem(name);
      return there;
    } catch {
      return false;
    }
  },
  names(start) {
    try {
      return Object.keys(localStorage).filter((name) => name.startsWith(start));
    } catch {
      return [];
    }
  },
};

let key = kept.get("key", null);
let chats = [];
let chat = location.hash.startsWith("#chat-") ? location.hash.slice(6) : null;
let open = null;
let shown = "";
let count = MORE;
/** The items of the chat by their hashes. */
let items = new Map();
/** The drawings of its formulas by their hashes. */
let drawings = new Map();
/** What waits but could not be kept. */
let unkept = [];
/** What was done in this tab. */
const mine = new Set();
let asking = null;
/** Questions that were answered here, which the computer may still show. */
const answered = new Set();
let wake = () => {};

class Refused extends Error {
  constructor(status) {
    super();
    this.status = status;
  }
}

// What waits is kept one by one, as another tab may add or send some too.

function waiting() {
  const all = kept.names("waiting-").map((at) => ({ at, ...kept.get(at, {}) }));
  const known = all.filter((one) => one.act).concat(unkept);
  return known.sort((a, b) => (a.at < b.at ? -1 : 1));
}

/** Returns whether it was still waiting. */
function done(one) {
  const before = unkept.length;
  unkept = unkept.filter((other) => other.name !== one.name);
  return kept.remove(one.at) || unkept.length < before;
}

function name() {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function make(kind, look, ...inside) {
  const node = document.createElement(kind);
  if (look) node.className = look;
  node.append(...inside);
  return node;
}

function button(label, look, click) {
  const node = make("button", look, label);
  node.type = "button";
  node.addEventListener("click", click);
  return node;
}

/** The server has made this from Markdown and let nothing dangerous through. */
function text(html, look) {
  const node = make("div", `text ${look}`);
  node.innerHTML = html;
  for (const link of node.querySelectorAll("a")) {
    // Others lead to files on the computer.
    if (/^https?:/.test(link.getAttribute("href") ?? "")) {
      link.target = "_blank";
      link.rel = "noreferrer";
    } else {
      link.removeAttribute("href");
    }
  }
  for (const formula of node.querySelectorAll(".math")) {
    // The policy of the page forbids styles within the text itself.
    formula.innerHTML = drawings.get(formula.dataset.drawing) ?? "";
    const picture = formula.firstElementChild;
    if (!picture) {
      formula.textContent = formula.getAttribute("aria-label");
      continue;
    }
    picture.style.width = `${formula.dataset.width}em`;
    picture.style.height = `${formula.dataset.height}em`;
    if (formula.matches(".inline")) picture.style.verticalAlign = `-${formula.dataset.depth}em`;
  }
  return node;
}

/** Gives up once nothing arrives for this time. A bad connection is only slow. */
async function ask(path, body, time, signal) {
  const stop = new AbortController();
  let timer;
  const goOn = () => {
    clearTimeout(timer);
    timer = setTimeout(() => stop.abort(), time);
  };
  goOn();
  signal?.addEventListener("abort", () => stop.abort());
  try {
    const answer = await fetch(`/api/${path}`, {
      method: "POST",
      headers: { Authorization: `Bearer ${key}` },
      body: JSON.stringify(body),
      signal: stop.signal,
    });
    if (!answer.ok) throw new Refused(answer.status);
    const parts = [];
    const reader = answer.body.getReader();
    for (;;) {
      goOn();
      const { done, value } = await reader.read();
      if (done) break;
      parts.push(value);
    }
    return JSON.parse(await new Blob(parts).text());
  } finally {
    clearTimeout(timer);
  }
}

function trouble(why) {
  by("trouble").hidden = !why;
  by("trouble").textContent = why ?? "";
}

/** Waits, but not once there is a reason to go on. */
function pause(time) {
  return new Promise((done) => {
    const timer = setTimeout(done, time);
    wake = () => {
      clearTimeout(timer);
      done();
    };
  });
}

/** Returns whether there is no key any more. */
function forget() {
  const old = key;
  key = kept.get("key", null);
  // Another tab may have been paired again.
  if (key && key !== old) return false;
  key = null;
  kept.remove("key");
  [chats, open, chat] = [[], null, null];
  draw();
  return true;
}

// What the computer shows

async function follow() {
  let failures = 0;
  while (key) {
    // Nobody sees it, so nothing may count as seen.
    while (document.hidden) await pause(2 ** 31 - 1);
    const stop = new AbortController();
    asking = stop;
    const about = chat;
    try {
      const have = about ? [...items.keys()] : [];
      const body = { chat: about, count, have, drawings: [...drawings.keys()], state: shown };
      const view = await ask("poll", body, 40000, stop.signal);
      failures = 0;
      trouble(null);
      if (about === chat) take(view);
    } catch (error) {
      if (error.status === 401) {
        if (forget()) return;
        continue;
      }
      // Another chat was opened.
      if (asking !== stop) continue;
      console.warn(error);
      failures += 1;
      // One can be lost on the way.
      if (failures > 1) trouble("No connection to Verso. Trying again\u2026");
      await pause(Math.min(1000 * failures, 5000));
    }
  }
}

/** Asks again right now, as something else is of interest. */
function look() {
  const stop = asking;
  asking = null;
  shown = "";
  stop?.abort();
  wake();
}

function take(view) {
  shown = view.state;
  chats = view.chats;
  open = view.open;
  for (const [hash, svg] of Object.entries(view.drawings)) drawings.set(hash, svg);
  if (open) {
    const now = new Map();
    for (const { hash, item } of open.items) now.set(hash, item ?? items.get(hash));
    items = now;
  } else if (chat && !chats.some((line) => line.chat === chat)) {
    return go(null);
  }
  draw();
}

/** `back` says that the browser has changed the address already. */
function go(to, back) {
  if (to === chat) return;
  chat = to;
  open = null;
  items = new Map();
  drawings = new Map();
  count = MORE;
  atEnd = true;
  // The button of the phone goes back to the list.
  if (back) {
    // Nothing to do.
  } else if (to) history.pushState(null, "", `#chat-${to}`);
  else history.replaceState(null, "", "/");
  main.replaceChildren();
  draw();
  showDraft();
  look();
}

// What the reader does

let last = 0;

/** Returns whether it will be done. */
function act(what) {
  const one = { name: name(), act: what };
  if (new Blob([JSON.stringify(one)]).size > MOST_BYTES) {
    alert("This is too long to send");
    return false;
  }
  // In the order of the names, also between tabs.
  last = Math.max(last + 1, Date.now());
  const at = `waiting-${last}-${one.name}`;
  mine.add(one.name);
  if (!kept.set(at, one)) unkept.push({ at, ...one });
  draw();
  deliver();
  return true;
}

let delivering = false;

/**
 * Sends one after the other. The name says if one comes a second time, such as
 * from another tab that does the same.
 */
async function deliver() {
  if (delivering) return;
  delivering = true;
  let failures = 0;
  for (let next; key && (next = waiting()[0]);) {
    let problem;
    let begun;
    try {
      const outcome = await ask("act", { name: next.name, act: next.act }, 20000);
      failures = 0;
      problem = outcome.problem;
      if (next.act.new && mine.has(next.name)) begun = outcome.chat;
    } catch (error) {
      if (error.status === 401) {
        if (forget()) break;
        continue;
      }
      if (error.status !== 400 && error.status !== 413) {
        failures += 1;
        await new Promise((done) => setTimeout(done, Math.min(1000 * failures, 5000)));
        continue;
      }
      problem = "Verso did not understand this";
    }
    const first = done(next);
    draw();
    // What was written must not be lost with the chat.
    const words = next.act.send?.text ?? next.act.new?.text;
    if (problem && first) alert([problem, words].filter(Boolean).join("\n\n"));
    if (begun && !chat) go(begun);
  }
  delivering = false;
}

/** Stopping something much later would stop the wrong thing. */
async function now(what) {
  try {
    await ask("act", { name: name(), act: what }, 8000);
  } catch {
    alert("Verso could not be reached. Try again.");
  }
}

// Drawing

const fields = new Map();

/** Only changes what is different, as it would lose selections and scrolling. */
function put(node, version, inside) {
  if (fields.get(node) === version) return;
  fields.set(node, version);
  node.replaceChildren(...inside());
}

function draw() {
  const line = chats.find((line) => line.chat === chat);
  by("back").hidden = !chat;
  by("write").hidden = !chat || !key;
  by("stop").hidden = !line?.works;
  const [title, state] = by("title").children;
  title.textContent = chat ? (line?.title ?? "New chat") : "Verso";
  state.textContent = line ? [line.place, line.state].filter(Boolean).join(" \u00b7 ") : "";
  if (!key) {
    const how = "To pair this phone, choose \u201cRemote control\u201d in the Agent menu of Verso "
      + "on your computer, and scan the code there.";
    const some = waiting().length > 0;
    const rest = some ? [make("p", "empty", "What you have not sent yet is sent after that.")] : [];
    main.replaceChildren(make("p", "empty", how), ...rest);
  } else if (chat) {
    drawChat();
  } else {
    drawList();
  }
  drawAsk();
  drawQueue();
}

function drawList() {
  const places = new Map();
  for (const line of chats) {
    if (!places.has(line.place)) places.set(line.place, []);
    places.get(line.place).push(line);
  }
  const inside = [];
  for (const [place, lines] of places) {
    inside.push(make("h2", "", place));
    for (const line of lines) {
      const dot = make("i", `dot ${line.agent}${line.works ? " works" : ""}`);
      const state = make("span", "muted", line.state ?? line.agent);
      const about = make("div", "", make("span", "", line.title ?? "New chat"), state);
      const row = button("", `chat${line.asks ? " asks" : ""}`, () => go(line.chat));
      row.append(dot, about);
      inside.push(row);
    }
    const beside = lines[0].chat;
    const begin = (agent) => button(`New chat with ${agent}`, "", () => {
      const text = prompt(`First message to ${agent} in ${place}`)?.trim();
      if (text) act({ new: { beside, agent, text } });
    });
    inside.push(make("div", "new", begin("Claude"), begin("Codex")));
  }
  if (!inside.length) inside.push(make("p", "empty", "Connecting\u2026"));
  main.replaceChildren(...inside);
}

/** When it was sent, with the day unless that is today. */
function time(item) {
  if (!item.time) return "";
  const at = new Date(item.time * 1000);
  const clock = { hour: "2-digit", minute: "2-digit" };
  const today = at.toDateString() === new Date().toDateString();
  const label = at.toLocaleString([], today ? clock : { day: "numeric", month: "short", ...clock });
  return make("time", "", label);
}

function drawItem(item, index) {
  const node = drawInside(item, index);
  // A step has it in its row.
  if (["user", "from", "agent"].includes(item.kind)) node.prepend(time(item));
  return node;
}

function drawInside(item, index) {
  switch (item.kind) {
    case "user":
      return make("div", "item user", item.text);
    case "from":
      return make("div", "item from", make("div", "muted", `From ${item.name}`), text(item.html, ""));
    case "agent":
      return text(item.html, "item");
    case "step":
      return drawStep(item, index);
    default:
      return make("div", `item ${item.kind}`, item.text);
  }
}

function drawStep(item, index) {
  const row = button("", "", async () => {
    const more = node.querySelector("div");
    if (more) return more.remove();
    const place = make("div", "", make("p", "muted", "Loading\u2026"));
    node.append(place);
    try {
      const { detail, output } = await ask("step", { chat, index }, 15000);
      const parts = [detail, output].filter(Boolean).map((part) => make("pre", "", part));
      place.replaceChildren(...(parts.length ? parts : [make("p", "muted", "Nothing to show yet")]));
    } catch {
      place.replaceChildren(make("p", "muted", "This could not be loaded"));
    }
  });
  row.append(make("b", "", item.name), make("span", "", item.text));
  if (item.state === "running") row.append(make("i", "works", "\u2026"));
  row.append(time(item));
  const node = make("div", `step ${item.state}`, row);
  return node;
}

/** Whether the reader is at the end of the chat, and wants to stay there. */
let atEnd = true;

function toEnd() {
  if (chat && atEnd) main.scrollTop = main.scrollHeight;
}

main.addEventListener("scroll", () => {
  atEnd = main.scrollHeight - main.scrollTop - main.clientHeight < 60;
});
// Questions and the keyboard take some of its space.
new ResizeObserver(toEnd).observe(main);

function drawChat() {
  if (!open) {
    if (!main.children.length) main.append(make("p", "empty", "Loading\u2026"));
    return;
  }
  const old = new Map();
  for (const node of main.querySelectorAll("[data-hash]")) old.set(node.dataset.at, node);
  const nodes = open.items.map(({ hash }, place) => {
    const index = open.first + place;
    const known = old.get(String(index));
    if (known?.dataset.hash === hash) return known;
    const node = drawItem(items.get(hash), index);
    node.dataset.hash = hash;
    node.dataset.at = index;
    return node;
  });
  if (open.first > 0) {
    nodes.unshift(button("Show earlier", "item", () => {
      count += MORE;
      look();
    }));
  }
  for (const one of waiting()) {
    if (one.act.send?.chat === chat) nodes.push(make("div", "item waiting", one.act.send.text));
  }
  if (!nodes.length) nodes.push(make("p", "empty", "Nothing was said yet."));
  // What stays keeps its place on the screen when something comes above it.
  const first = [...old.values()].find((node) => nodes.includes(node));
  const before = first?.offsetTop;
  nodes.forEach((node, place) => {
    if (main.children[place] !== node) main.insertBefore(node, main.children[place] ?? null);
  });
  while (main.children.length > nodes.length) main.lastChild.remove();
  if (atEnd) toEnd();
  else if (first) main.scrollTop += first.offsetTop - before;
}

function drawAsk() {
  const place = by("ask");
  const question = chat && open?.ask;
  place.hidden = !question || answered.has(question.id);
  if (place.hidden) return put(place, "", () => []);
  put(place, `${chat} ${question.id}`, () => {
    const about = chat;
    const reply = (answer) => {
      answered.add(question.id);
      act({ answer: { chat: about, ask: question.id, answer } });
    };
    const inside = [make("b", "", question.title)];
    if (question.plan) inside.push(text(question.plan, ""));
    if (question.detail) inside.push(make("pre", "", question.detail));
    const chosen = question.questions.map(() => []);
    const allow = button(question.questions.length ? "Answer" : "Allow", "main", () => {
      reply(question.questions.length ? { options: chosen } : "allow");
    });
    allow.disabled = question.questions.length > 0;
    question.questions.forEach((one, index) => {
      inside.push(make("p", "", one.text));
      for (const [label, about] of one.options) {
        const box = make("input");
        box.type = one.several ? "checkbox" : "radio";
        box.name = `question-${index}`;
        box.addEventListener("change", () => {
          if (!one.several) chosen[index] = [];
          if (box.checked) chosen[index].push(label);
          else chosen[index] = chosen[index].filter((other) => other !== label);
          allow.disabled = chosen.some((labels) => !labels.length);
        });
        const words = make("span", "", label, make("div", "muted", about));
        inside.push(make("label", "", box, words));
      }
    });
    inside.push(make("div", "buttons", button("Decline", "", () => reply("deny")), allow));
    return inside;
  });
}

function drawQueue() {
  const place = by("queue");
  const queue = (chat && open?.queue) || [];
  place.hidden = !queue.length;
  put(place, JSON.stringify([chat, queue, open?.paused]), () => {
    const about = chat;
    const rows = queue.map((queued) => {
      const from = queued.from ? `${queued.from}: ` : "";
      const remove = button("Remove", "", () => now({ unqueue: { chat: about, id: queued.id } }));
      return make("div", "", make("span", "", from + queued.text), remove);
    });
    const next = button("Send next", "", () => now({ resume: { chat: about } }));
    const title = make("div", "muted", make("span", "", "Sent when the agent is done"));
    if (open?.paused || queue[0]?.held) title.append(next);
    return queue.length ? [title, ...rows] : [];
  });
}

// The message being written

const message = by("text");

function fit() {
  // Nothing has a height while it is hidden.
  if (!message.offsetParent) return;
  message.style.height = "auto";
  message.style.height = `${message.scrollHeight + 2}px`;
}

function showDraft() {
  message.value = kept.get(`draft-${chat}`, "");
  fit();
}

message.addEventListener("input", () => {
  kept.set(`draft-${chat}`, message.value);
  fit();
});

by("write").addEventListener("submit", (event) => {
  event.preventDefault();
  const words = message.value.trim();
  if (!words) return;
  atEnd = true;
  if (!act({ send: { chat, text: words } })) return;
  kept.remove(`draft-${chat}`);
  showDraft();
});

by("stop").addEventListener("click", () => now({ stop: { chat } }));
by("back").addEventListener("click", () => go(null));
addEventListener("popstate", () => {
  go(location.hash.startsWith("#chat-") ? location.hash.slice(6) : null, true);
});
// The phone ends connections while the page is out of view.
document.addEventListener("visibilitychange", () => {
  look();
  deliver();
});
addEventListener("online", look);
// Another tab has written or sent something.
addEventListener("storage", (event) => {
  if (!event.key?.startsWith("waiting-")) return;
  draw();
  deliver();
});

async function begin() {
  const code = /^#([0-9a-f]{64})$/.exec(location.hash)?.[1];
  if (code) {
    // Only once it is used, so that reloading tries again.
    const used = () => history.replaceState(null, "", "/");
    try {
      key = (await ask("pair", { code }, 15000)).key;
      kept.set("key", key);
      used();
    } catch (error) {
      if (error.status) used();
      const old = "This code was used or is too old. Make a new one on the computer.";
      if (!key) trouble(error.status === 401 ? old : "No connection to Verso. Reload to try again.");
    }
  }
  draw();
  showDraft();
  deliver();
  follow();
}

begin();
