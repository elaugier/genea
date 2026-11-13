"use strict";

// Web client of the embedded local server. Reads render application state;
// writes can only create proposals and decide pending ones, which a human
// confirms. Mutating requests carry the per-process token served by
// /api/write-token, and nothing is ever applied without confirmation.
// Change notifications arrive over the same-origin WebSocket.

const state = {
  view: "people",
  people: [],
  selected: null,
  person: null,
  search: "",
  socket: null,
  refreshTimer: null,
  timelinePerson: null,
  writeToken: null,
};

const $ = (selector) => document.querySelector(selector);

function node(tag, props = {}, ...children) {
  const element = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === null || value === undefined) continue;
    if (key === "class") {
      element.className = value;
    } else if (key === "text") {
      element.textContent = value;
    } else if (key.startsWith("on") && typeof value === "function") {
      element.addEventListener(key.slice(2).toLowerCase(), value);
    } else if (key === "dataset") {
      for (const [name, data] of Object.entries(value)) element.dataset[name] = data;
    } else {
      element.setAttribute(key, value);
    }
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    element.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return element;
}

function svgNode(tag, props = {}, ...children) {
  const element = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === null || value === undefined) continue;
    element.setAttribute(key, value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    element.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return element;
}

let noticeTimer = null;
function notify(message, kind = "info") {
  const notice = $("#notice");
  notice.textContent = message;
  notice.dataset.kind = kind;
  notice.hidden = false;
  if (noticeTimer) clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => {
    notice.hidden = true;
  }, kind === "error" ? 10000 : 5000);
}

async function api(path) {
  const response = await fetch(path, { headers: { Accept: "application/json" } });
  return readJson(response);
}

async function apiSend(path, method, body) {
  if (!state.writeToken) {
    await acquireWriteToken();
  }
  const headers = { Accept: "application/json" };
  if (state.writeToken) headers["X-Genea-Write"] = state.writeToken;
  const init = { method, headers };
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  const response = await fetch(path, init);
  return readJson(response);
}

async function readJson(response) {
  if (!response.ok) {
    let message = `Erreur HTTP ${response.status}`;
    try {
      const payload = await response.json();
      if (payload && payload.error) message = payload.error;
    } catch {
      /* non-JSON error body */
    }
    throw new Error(message);
  }
  return response.json();
}

async function acquireWriteToken() {
  try {
    const data = await api("/api/write-token");
    state.writeToken = data.token || null;
  } catch {
    state.writeToken = null; // writes stay disabled until the token is available
  }
}

function escapeDate(value) {
  return value === null || value === undefined ? "date inconnue" : String(value);
}

function lifeSpan(summary) {
  const birth = summary.birth;
  const death = summary.death;
  if (birth && death) return `${birth} – ${death}`;
  if (birth) return `né(e) ${birth}`;
  if (death) return `décédé(e) ${death}`;
  return "dates inconnues";
}

function failure(container, error) {
  container.replaceChildren(
    node("div", { class: "error-box" }, `Impossible de charger les données : ${error.message}`)
  );
}

// ---------------------------------------------------------------- navigation

const viewSections = {
  people: "view-people",
  timeline: "view-timeline",
  sources: "view-sources",
  proposals: "view-proposals",
  audit: "view-audit",
};

function switchView(view) {
  state.view = view;
  for (const [name, id] of Object.entries(viewSections)) {
    $(`#${id}`).hidden = name !== view;
  }
  for (const button of document.querySelectorAll(".nav-item")) {
    button.classList.toggle("is-active", button.dataset.view === view);
  }
  $("#main").focus({ preventScroll: true });
  if (view === "people") loadPeople(state.search);
  if (view === "timeline") showTimeline(state.timelinePerson);
  if (view === "sources") loadSources();
  if (view === "proposals") loadProposals();
  if (view === "audit") loadAudit();
}

for (const button of document.querySelectorAll(".nav-item")) {
  button.addEventListener("click", () => switchView(button.dataset.view));
}

// -------------------------------------------------------------------- people

let searchTimer = null;
$("#people-search").addEventListener("input", (event) => {
  state.search = event.target.value.trim();
  if (searchTimer) clearTimeout(searchTimer);
  searchTimer = setTimeout(() => loadPeople(state.search), 220);
});

async function loadPeople(query) {
  const list = $("#people-list");
  const count = $("#people-count");
  try {
    const suffix = query ? `&q=${encodeURIComponent(query)}` : "";
    const data = await api(`/api/people?limit=200${suffix}`);
    state.people = data.items;
    count.textContent =
      data.total === 0
        ? "Aucune personne."
        : `${data.total} personne(s)${query ? " correspondante(s)" : ""}.`;
    list.replaceChildren();
    for (const person of data.items) {
      const isActive = person.id === state.selected;
      const card = node(
        "button",
        {
          class: `person-card${isActive ? " is-active" : ""}`,
          type: "button",
          onclick: () => loadPerson(person.id),
        },
        node("strong", { text: person.name }),
        node("span", { text: `${lifeSpan(person)} · ${person.id}` })
      );
      list.append(node("li", {}, card));
    }
    if (data.items.length === 0) {
      list.append(node("li", { class: "empty" }, "Aucun résultat."));
    }
  } catch (error) {
    count.textContent = "";
    failure(list, error);
  }
}

async function loadPerson(id) {
  state.selected = id;
  for (const card of document.querySelectorAll(".person-card")) {
    card.classList.toggle("is-active", card.textContent.includes(id));
  }
  const detail = $("#person-detail");
  detail.replaceChildren(node("p", { class: "empty" }, "Chargement de la fiche…"));
  try {
    const [person, tree] = await Promise.all([
      api(`/api/people/${encodeURIComponent(id)}`),
      api(`/api/people/${encodeURIComponent(id)}/tree?depth=3`).catch(() => null),
    ]);
    state.person = person;
    renderPerson(person, tree);
  } catch (error) {
    failure(detail, error);
  }
}

function sectionTitle(title) {
  return node("h3", { class: "section-title", text: title });
}

function renderPerson(detail, tree) {
  const person = detail.person;
  const container = $("#person-detail");
  const sex = person.sex ? person.sex : "non renseigné";
  const names = person.names.map((name) =>
    node(
      "div",
      {},
      node("strong", { text: name.value }),
      node("span", { class: "pill", text: name.kind }),
      name.is_primary ? node("span", { class: "pill", text: "principal" }) : null
    )
  );

  const metadata = node(
    "dl",
    { class: "meta" },
    node("div", {}, node("dt", { text: "Identifiant" }), node("dd", { text: person.id })),
    node("div", {}, node("dt", { text: "Sexe" }), node("dd", { text: sex })),
    node("div", {}, node("dt", { text: "Révision" }), node("dd", { text: String(person.revision) }))
  );

  const header = node(
    "div",
    { class: "detail-head" },
    node("div", {}, node("h2", { text: person.display_name || person.id }), node("p", { class: "muted", text: person.id })),
    node(
      "button",
      {
        class: "pill",
        type: "button",
        onclick: () => {
          state.timelinePerson = person.id;
          switchView("timeline");
        },
      },
      "Chronologie de cette personne"
    )
  );

  const fragments = [header, metadata];
  if (person.notes) fragments.push(node("p", { text: person.notes }));

  fragments.push(sectionTitle("Noms"));
  fragments.push(node("div", { class: "stack" }, names.length ? names : [node("p", { class: "empty" }, "Aucun nom.")]));

  fragments.push(sectionTitle("Événements"));
  if (detail.events.length === 0) {
    fragments.push(node("p", { class: "empty" }, "Aucun événement."));
  } else {
    const events = node("div", { class: "stack" });
    for (const view of detail.events) {
      const event = view.event;
      const participants = view.participants.map((participant) => participant.name).join(", ");
      events.append(
        node(
          "div",
          { class: "entry" },
          node("strong", { text: eventLabel(event.kind) }),
          node("div", { class: "muted", text: `${escapeDate(event.date)}${event.place ? ` · ${event.place.name}` : ""}` }),
          participants ? node("small", { text: participants }) : null
        )
      );
    }
    fragments.push(events);
  }

  fragments.push(sectionTitle("Relations"));
  if (detail.relationships.length === 0) {
    fragments.push(node("p", { class: "empty" }, "Aucune relation."));
  } else {
    const relationships = node("div", { class: "stack" });
    for (const view of detail.relationships) {
      const people = view.people.map((entry) => entry.name).join(", ");
      relationships.append(
        node(
          "div",
          { class: "entry" },
          node("strong", { text: relationshipLabel(view.relationship.kind) }),
          node("div", { class: "muted", text: people }),
          node("small", { text: view.relationship.id })
        )
      );
    }
    fragments.push(relationships);
  }

  fragments.push(sectionTitle("Assertions"));
  if (detail.assertions.length === 0) {
    fragments.push(node("p", { class: "empty" }, "Aucune assertion."));
  } else {
    const assertions = node("div", { class: "stack" });
    for (const assertion of detail.assertions) {
      assertions.append(
        node(
          "div",
          { class: "entry" },
          node("span", { class: "status", text: assertion.status }),
          node("div", { text: assertion.proposition }),
          node("small", { text: `${assertion.source_ids.length} source(s) · confiance ${Math.round(assertion.confidence * 100)} %` })
        )
      );
    }
    fragments.push(assertions);
  }

  fragments.push(sectionTitle("Médias"));
  if (detail.media.length === 0) {
    fragments.push(node("p", { class: "empty" }, "Aucun média."));
  } else {
    const grid = node("div", { class: "media-grid" });
    for (const media of detail.media) {
      const url = `/api/media/${encodeURIComponent(media.id)}`;
      const figure = node("figure");
      if (media.mime_type.startsWith("image/")) {
        figure.append(node("img", { src: url, alt: media.caption || media.file_name, loading: "lazy" }));
      }
      figure.append(
        node(
          "figcaption",
          {},
          node("a", { href: url, target: "_blank", rel: "noopener", text: media.file_name }),
          node("div", { text: `${media.kind} · ${media.byte_size} octets` })
        )
      );
      grid.append(figure);
    }
    fragments.push(grid);
  }

  fragments.push(sectionTitle("Arbre"));
  if (tree) {
    fragments.push(renderTree(tree));
  } else {
    fragments.push(node("p", { class: "empty" }, "Arbre indisponible pour cette personne."));
  }

  container.replaceChildren(...fragments);
}

function eventLabel(kind) {
  if (typeof kind === "string") return kind;
  if (kind && typeof kind === "object") {
    const [name, payload] = Object.entries(kind)[0] || ["événement", null];
    return payload && payload !== name ? `${name} (${payload})` : name;
  }
  return "événement";
}

function relationshipLabel(kind) {
  if (typeof kind === "string") return kind;
  if (kind && typeof kind === "object") {
    const [name, payload] = Object.entries(kind)[0] || ["relation", null];
    return payload && payload !== name ? `${name} (${payload})` : name;
  }
  return "relation";
}

// ---------------------------------------------------------------------- tree

function renderTree(tree) {
  const wrap = node("div", { class: "tree-wrap" });
  const nodes = [...tree.nodes].sort(
    (left, right) =>
      left.generation - right.generation || left.person.name.localeCompare(right.person.name)
  );
  if (nodes.length === 0) {
    wrap.append(node("p", { class: "empty" }, "Arbre vide."));
    return wrap;
  }

  const byGeneration = new Map();
  for (const entry of nodes) {
    if (!byGeneration.has(entry.generation)) byGeneration.set(entry.generation, []);
    byGeneration.get(entry.generation).push(entry);
  }
  const generations = [...byGeneration.keys()].sort((left, right) => left - right);
  const columnWidth = 210;
  const rowHeight = 104;
  const padding = 28;
  const maxColumns = Math.max(...generations.map((generation) => byGeneration.get(generation).length));
  const width = padding * 2 + maxColumns * columnWidth;
  const height = padding * 2 + generations.length * rowHeight + 18;

  const positions = new Map();
  const svg = svgNode("svg", {
    class: "tree-svg",
    viewBox: `0 0 ${width} ${height}`,
    width,
    height,
    role: "img",
    "aria-label": `Arbre généalogique de ${tree.root.name}`,
  });

  generations.forEach((generation, row) => {
    const label = generation === 0 ? "racine" : generation > 0 ? `+${generation}` : `${generation}`;
    svg.append(
      svgNode(
        "text",
        { class: "generation-label", x: 10, y: padding + row * rowHeight + 20 },
        label
      )
    );
    const entries = byGeneration.get(generation);
    entries.forEach((entry, column) => {
      const x = padding + column * columnWidth + columnWidth / 2;
      const y = padding + row * rowHeight + 48;
      positions.set(entry.person.id, { x, y });
    });
  });

  for (const edge of tree.edges) {
    const from = positions.get(edge.from);
    const to = positions.get(edge.to);
    if (!from || !to) continue;
    svg.append(
      svgNode("line", {
        class: "edge",
        x1: from.x,
        y1: from.y,
        x2: to.x,
        y2: to.y,
      })
    );
  }

  for (const entry of nodes) {
    const position = positions.get(entry.person.id);
    if (!position) continue;
    const isRoot = entry.person.id === tree.root.id;
    const group = svgNode("g", {
      class: `node${isRoot ? " root" : ""}`,
      transform: `translate(${position.x - 88}, ${position.y - 26})`,
      tabindex: "0",
      role: "link",
      "aria-label": entry.person.name,
    });
    group.append(
      svgNode("rect", { width: 176, height: 52, rx: 8 }),
      svgNode("text", { x: 10, y: 21, "font-size": "13", "font-weight": "600" }, truncate(entry.person.name, 24)),
      svgNode("text", { class: "sub", x: 10, y: 38 }, lifeSpan(entry.person))
    );
    group.addEventListener("click", () => loadPerson(entry.person.id));
    group.addEventListener("keydown", (event) => {
      if (event.key === "Enter" || event.key === " ") loadPerson(entry.person.id);
    });
    svg.append(group);
  }

  wrap.append(svg);
  if (tree.truncated) {
    wrap.append(node("p", { class: "muted" }, "Arbre tronqué ; ouvrez une autre personne pour explorer."));
  }
  return wrap;
}

function truncate(value, length) {
  const text = String(value);
  return text.length > length ? `${text.slice(0, length - 1)}…` : text;
}

// ------------------------------------------------------------------ timeline

async function showTimeline(personId) {
  state.timelinePerson = personId || null;
  const list = $("#timeline");
  const subject = $("#timeline-subject");
  subject.textContent = personId ? `Filtrée sur ${personId}` : "Toutes les personnes, événements datés et non datés.";
  list.replaceChildren(node("li", { class: "empty" }, "Chargement…"));
  try {
    const suffix = personId ? `&person=${encodeURIComponent(personId)}` : "";
    const data = await api(`/api/timeline?limit=500${suffix}`);
    list.replaceChildren();
    if (data.subject) {
      subject.textContent = `Sujet : ${data.subject.name} · ${data.entries.length} événement(s)`;
    }
    if (data.entries.length === 0) {
      list.append(node("li", { class: "empty" }, "Aucun événement."));
      return;
    }
    for (const entry of data.entries) {
      const event = entry.event.event;
      const participants = entry.event.participants.map((person) => person.name).join(", ");
      list.append(
        node(
          "li",
          {},
          node("div", { class: "when", text: entry.date_label || "sans date" }),
          node("div", { class: "what", text: eventLabel(event.kind) }),
          node("div", { text: participants }),
          event.place ? node("small", { class: "muted", text: `Lieu : ${event.place.name}` }) : null,
          event.description ? node("p", { class: "muted", text: event.description }) : null
        )
      );
    }
    if (data.undated > 0) {
      list.append(node("li", { class: "muted" }, `${data.undated} événement(s) sans date.`));
    }
  } catch (error) {
    failure(list, error);
  }
}

// ------------------------------------------------------------------- sources

async function loadSources() {
  const container = $("#sources");
  container.replaceChildren(node("p", { class: "empty" }, "Chargement…"));
  try {
    const data = await api("/api/sources?limit=300");
    container.replaceChildren();
    if (data.items.length === 0) {
      container.append(node("p", { class: "empty" }, "Aucune source."));
      return;
    }
    for (const source of data.items) {
      container.append(
        node(
          "article",
          { class: "card" },
          node("h3", { text: source.title }),
          node("p", { class: "muted", text: source.kind }),
          source.repository ? node("p", { text: `Dépôt : ${source.repository}` }) : null,
          source.citation ? node("pre", { text: source.citation }) : null,
          node("small", { class: "muted", text: source.id })
        )
      );
    }
  } catch (error) {
    failure(container, error);
  }
}

// ----------------------------------------------------------------- proposals

async function loadProposals() {
  const container = $("#proposals");
  container.replaceChildren(node("p", { class: "empty" }, "Chargement…"));
  try {
    const data = await api("/api/proposals");
    container.replaceChildren();
    const pending = data.filter((view) => view.proposal.status === "pending").length;
    updateProposalBadge(pending);
    if (data.length === 0) {
      container.append(node("p", { class: "empty" }, "Aucune proposition."));
      return;
    }
    for (const view of data) {
      const proposal = view.proposal;
      container.append(
        node(
          "article",
          { class: "card" },
          node(
            "div",
            { class: "detail-head" },
            node("h3", { text: proposal.title }),
            node("span", { class: `status ${proposal.status}`, text: proposal.status })
          ),
          node("p", { class: "muted", text: `Acteur : ${proposal.actor} · ${proposal.id}` }),
          proposal.rationale ? node("p", { text: proposal.rationale }) : null,
          node("p", { class: "muted", text: `Mutation : ${view.mutation.kind_code || "inconnue"}` }),
          node(
            "details",
            {},
            node("summary", { text: "Contenu proposé" }),
            node("pre", { text: JSON.stringify(proposal.payload, null, 2) })
          ),
          proposal.status === "pending" ? proposalActions(view) : null
        )
      );
    }
  } catch (error) {
    failure(container, error);
  }
}

function proposalActions(view) {
  const id = view.proposal.id;
  const actions = node("div", { class: "proposal-actions" });
  const accept = node("button", { class: "btn btn-accept", type: "button", text: "Accepter" });
  const reject = node("button", { class: "btn btn-reject", type: "button", text: "Rejeter" });
  accept.addEventListener("click", () => decideProposal(id, "accept"));
  reject.addEventListener("click", () => decideProposal(id, "reject"));
  actions.append(accept, reject);
  return actions;
}

async function decideProposal(id, decision) {
  try {
    await apiSend(`/api/proposals/${encodeURIComponent(id)}/${decision}`, "POST");
    notify(
      decision === "accept"
        ? "Proposition acceptée : la mutation est appliquée."
        : "Proposition rejetée : rien n'a été écrit.",
      "ok"
    );
    loadProposals();
    loadStats();
    refreshPendingCount();
  } catch (error) {
    notify(`Décision impossible : ${error.message}`, "error");
  }
}

async function submitPersonProposal(event) {
  event.preventDefault();
  const name = $("#proposal-name").value.trim();
  const sex = $("#proposal-sex").value || null;
  const notes = $("#proposal-notes").value.trim();
  if (!name) {
    notify("Un nom est nécessaire pour proposer une personne.", "error");
    return;
  }
  const mutation = {
    type: "create_person",
    command: {
      names: [{ value: name, kind: "birth", is_primary: true }],
      sex,
      notes: notes || null,
    },
  };
  try {
    const view = await apiSend("/api/proposals", "POST", {
      mutation,
      rationale: `Personne « ${name} » proposée depuis l'interface web locale.`,
    });
    notify(`Proposition « ${view.proposal.title} » créée ; elle attend votre confirmation.`);
    $("#proposal-form").reset();
    loadProposals();
  } catch (error) {
    notify(`Proposition impossible : ${error.message}`, "error");
  }
}

function updateProposalBadge(count) {
  const badge = $("#proposal-count");
  badge.textContent = String(count);
  badge.hidden = count === 0;
}

// --------------------------------------------------------------------- audit

async function loadAudit() {
  const body = $("#audit tbody");
  body.replaceChildren(node("tr", {}, node("td", { colspan: "5" }, "Chargement…")));
  try {
    const data = await api("/api/audit?limit=200");
    body.replaceChildren();
    if (data.length === 0) {
      body.append(node("tr", {}, node("td", { colspan: "5" }, "Aucune entrée.")));
      return;
    }
    for (const entry of data) {
      body.append(
        node(
          "tr",
          {},
          node("td", { text: new Date(entry.at).toLocaleString("fr-FR") }),
          node("td", { text: entry.actor }),
          node("td", { text: entry.action }),
          node("td", { text: `${entry.entity_kind} · ${entry.entity_id}` }),
          node("td", {}, node("code", { text: JSON.stringify(entry.details) }))
        )
      );
    }
  } catch (error) {
    body.replaceChildren(node("tr", {}, node("td", { colspan: "5", class: "error-box" }, error.message)));
  }
}

// ------------------------------------------------------------------- status

async function loadStats() {
  try {
    const stats = await api("/api/stats");
    $("#stats").textContent =
      `${stats.people} personnes · ${stats.events} événements · ` +
      `${stats.relationships} relations · ${stats.sources} sources · schéma v${stats.schema_version}`;
  } catch (error) {
    $("#stats").textContent = `Statistiques indisponibles : ${error.message}`;
  }
}

async function refreshPendingCount() {
  try {
    const data = await api("/api/proposals?status=pending");
    updateProposalBadge(data.length);
  } catch {
    /* the badge is cosmetic */
  }
}

function scheduleRefresh() {
  if (state.refreshTimer) clearTimeout(state.refreshTimer);
  state.refreshTimer = setTimeout(() => {
    loadStats();
    refreshPendingCount();
    if (state.view === "people") {
      if (state.selected) loadPerson(state.selected);
      else loadPeople(state.search);
    } else if (state.view === "timeline") {
      showTimeline(state.timelinePerson);
    } else if (state.view === "sources") {
      loadSources();
    } else if (state.view === "proposals") {
      loadProposals();
    } else if (state.view === "audit") {
      loadAudit();
    }
  }, 250);
}

// -------------------------------------------------------------- websocket

function setLive(stateName, label) {
  const element = $("#live");
  element.dataset.state = stateName;
  element.textContent = label;
}

function connectEvents() {
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  let socket;
  try {
    socket = new WebSocket(`${scheme}://${location.host}/api/events`);
  } catch {
    setLive("offline", "Temps réel indisponible");
    return;
  }
  state.socket = socket;
  setLive("connecting", "Connexion…");

  socket.addEventListener("open", () => setLive("online", "Synchronisé"));
  socket.addEventListener("message", (event) => {
    let payload;
    try {
      payload = JSON.parse(event.data);
    } catch {
      return;
    }
    if (payload.type === "data_changed" || payload.type === "lagged") {
      if (payload.type === "lagged") notify("Notifications regroupées, rafraîchissement complet.", "info");
      scheduleRefresh();
    }
  });
  socket.addEventListener("close", () => {
    setLive("offline", "Hors ligne");
    state.socket = null;
    setTimeout(connectEvents, 3000);
  });
  socket.addEventListener("error", () => setLive("offline", "Hors ligne"));
}

// --------------------------------------------------------------------- boot

loadStats();
refreshPendingCount();
loadPeople("");
connectEvents();
acquireWriteToken();
$("#proposal-form").addEventListener("submit", submitPersonProposal);
