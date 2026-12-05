"use strict";

// Web client of the embedded local server. Reads render application state;
// edits use proposals and file imports use an explicit confirmation.
// Mutating requests carry the per-process token served by /api/write-token.
// Change notifications arrive over the same-origin WebSocket.

const state = {
  view: "chat",
  people: [],
  selected: null,
  person: null,
  search: "",
  socket: null,
  refreshTimer: null,
  timelinePerson: null,
  writeToken: null,
  peopleDirectory: [],
  chat: {
    conversationId: null,
    busy: false,
    streamed: "",
  },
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
  chat: "view-chat",
  sources: "view-sources",
  proposals: "view-proposals",
  trash: "view-trash",
  audit: "view-audit",
  files: "view-files",
};

function switchView(view) {
  state.view = view;
  for (const [name, id] of Object.entries(viewSections)) {
    $(`#${id}`).hidden = name !== view;
  }
  for (const button of document.querySelectorAll(".nav-item")) {
    const active = button.dataset.view === view;
    button.classList.toggle("is-active", active);
    if (active) button.setAttribute("aria-current", "true");
    else button.removeAttribute("aria-current");
  }
  $("#main").focus({ preventScroll: true });
  if (view === "people") loadPeople(state.search);
  if (view === "timeline") showTimeline(state.timelinePerson);
  if (view === "chat" && !$("#chat-panel").hidden) {
    loadConversations();
    $("#chat-input").focus();
  }
  if (view === "sources") loadSources();
  if (view === "proposals") loadProposals();
  if (view === "trash") loadTrash();
  if (view === "audit") loadAudit();
}

for (const button of document.querySelectorAll(".nav-item")) {
  button.addEventListener("click", () => switchView(button.dataset.view));
}

// ------------------------------------------------------------ workspace files

// Fallback values (the server's own limits) used until /api/workspace answers,
// so the size check is never silently disabled.
const fileLimits = { gedcom: 64 * 1048576, backup: 128 * 1048576 };

async function loadWorkspace() {
  try {
    const data = await api("/api/workspace");
    if (Number.isFinite(data.gedcom_limit)) fileLimits.gedcom = data.gedcom_limit;
    if (Number.isFinite(data.backup_limit)) fileLimits.backup = data.backup_limit;
    if (data.workspace.kind === "companion") {
      document.body.classList.add("companion");
      $("#demo-banner").hidden = !data.workspace.demo;
      $("#demo-return").hidden = true;
      openCompanionView();
      return;
    }
    $("#chat-loading").hidden = true;
    $("#chat-setup").hidden = data.assistant;
    $("#chat-panel").hidden = !data.assistant;
    $("#chat-actions").hidden = !data.assistant;
    $("#chat-standalone").hidden = data.workspace.kind !== "standard";
    if (data.assistant) {
      $("#chat-provider").textContent = data.provider.demo
        ? "Mode démo · Quelques commandes sont simulées, par exemple « arbre de Marcel Verdier »."
        : `Modèle configuré : ${data.provider.model}. Les propositions attendent votre confirmation.`;
      $("#chat-input").disabled = false;
      $("#chat-send").disabled = false;
      if (state.view === "chat") {
        loadConversations();
        $("#chat-input").focus({ preventScroll: true });
      }
    }
    if (data.workspace.kind === "home") {
      for (const id of ["demo-open", "chat-demo-open"]) {
        $(`#${id}`).href = `http://${data.workspace.demo}/`;
        $(`#${id}`).hidden = false;
      }
      $("#chat-config-path").textContent = data.workspace.config_path;
      $("#chat-setup-steps").hidden = false;
    }
    if (data.workspace.kind === "demo") {
      $("#demo-return").href = `http://${data.workspace.home}/`;
      $("#demo-banner").hidden = false;
      $("#first-run").hidden = true;
    }
  } catch (error) {
    $("#chat-loading").textContent = `Impossible de lire la configuration de l’assistant. ${error.message}`;
  }
}

function openCompanionView() {
  const params = new URLSearchParams(location.search);
  const view = params.get("view");
  const person = params.get("person");
  if (view === "timeline") {
    state.timelinePerson = person;
    switchView("timeline");
    return;
  }
  if (view === "files") {
    switchView("files");
    return;
  }
  state.search = view === "search" ? params.get("q") || "" : "";
  $("#people-search").value = state.search;
  switchView("people");
  if (person && ["person", "tree", "media"].includes(view)) {
    const treeDepth = Math.max(1, Math.min(8, parseInt(params.get("depth"), 10) || 3));
    loadPerson(person, {
      treeDepth,
      section: view === "tree" || view === "media" ? view : null,
    });
  }
}

async function fileRequest(path, file) {
  if (!state.writeToken) await acquireWriteToken();
  const headers = { "X-Genea-Write": state.writeToken || "" };
  if (file) headers["Content-Type"] = "application/octet-stream";
  const response = await fetch(`/api/files/${path}`, { method: "POST", headers, body: file });
  if (!response.ok) await readJson(response);
  return response;
}

function renderWarnings(report, warnings, total = warnings.length) {
  if (!total) return;
  const details = node("details", { open: true },
    node("summary", {}, `Avertissements (${total})`),
    node("ul", {}, warnings.map((warning) => node("li", {}, warning)))
  );
  if (total > warnings.length) {
    details.append(node("p", { class: "muted" }, `${warnings.length} avertissements affichés.`));
  }
  report.append(details);
}

function renderFileReport(report, data, heading) {
  const labels = {
    people: "personnes", events: "événements", relationships: "relations",
    sources: "sources", assertions: "assertions", media: "pièces jointes",
  };
  const counts = Object.entries(labels)
    .filter(([key]) => Object.hasOwn(data.counts, key))
    .map(([key, label]) => `${data.counts[key]} ${label}`).join(" · ");
  report.replaceChildren(node("p", {}, node("strong", {}, heading)), node("p", {}, counts));
  const warnings = data.warnings || [];
  renderWarnings(report, warnings, data.counts.warnings || warnings.length);
}

function wireFileForm(form) {
  const kind = form.dataset.fileKind;
  const input = form.querySelector('input[type="file"]');
  const preview = form.querySelector('button[type="submit"]');
  const apply = form.querySelector("[data-apply]");
  const report = form.querySelector("[data-report]");
  let analyzedFile = null;
  let busy = false;

  input.addEventListener("change", () => {
    analyzedFile = null;
    apply.hidden = true;
    report.replaceChildren();
  });

  async function submit(operation) {
    if (busy) return;
    const applying = operation === "apply";
    const file = applying ? analyzedFile : input.files[0];
    if (!file) return;
    if (file.size > fileLimits[kind]) {
      report.textContent = `Le fichier dépasse la limite de ${fileLimits[kind] / 1048576} Mio.`;
      return;
    }
    busy = true;
    input.disabled = preview.disabled = apply.disabled = true;
    apply.hidden = true;
    report.textContent = applying ? "Enregistrement…" : "Analyse du fichier…";
    try {
      const response = await fileRequest(`${kind}/${operation}`, file);
      const data = await response.json();
      if (applying) {
        analyzedFile = null;
        input.value = "";
        renderFileReport(report, data, kind === "backup" ? "Restauration terminée" : "Import terminé");
        report.append(node("button", {
          class: "btn", type: "button", onClick: () => switchView("people"),
        }, "Voir les personnes"));
        loadStats();
      } else {
        analyzedFile = file;
        renderFileReport(report, data, "Aperçu du fichier");
        apply.hidden = false;
      }
    } catch (error) {
      analyzedFile = null;
      report.textContent = error.message;
    } finally {
      busy = false;
      input.disabled = preview.disabled = apply.disabled = false;
    }
  }

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    submit("preview");
  });
  apply.addEventListener("click", () => submit("apply"));
}

function downloadFile(blob, name) {
  const url = URL.createObjectURL(blob);
  const link = node("a", { href: url, download: name });
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10000);
}

function wireDownload(button, path, save) {
  button.addEventListener("click", async () => {
    button.disabled = true;
    try {
      await save(await fileRequest(path));
    } catch (error) {
      notify(error.message, "error");
    } finally {
      button.disabled = false;
    }
  });
}

for (const form of document.querySelectorAll(".workspace-file-form")) wireFileForm(form);
wireDownload($("#backup-download"), "backup", async (response) => {
  const date = new Date().toISOString().slice(0, 10);
  downloadFile(await response.blob(), `genea-sauvegarde-${date}.json`);
});
wireDownload($("#gedcom-export"), "export-gedcom", async (response) => {
  const data = await response.json();
  const report = $("#gedcom-export-report");
  report.replaceChildren();
  renderWarnings(report, data.warnings);
  downloadFile(new Blob([data.text], { type: "text/plain;charset=utf-8" }), "genea.ged");
});
$("#first-create").addEventListener("click", () => {
  switchView("proposals");
  $("#proposal-kind").value = "person";
  updateProposalGroup();
  $("#proposal-name").focus();
});
for (const id of ["first-import", "chat-import"]) {
  $(`#${id}`).addEventListener("click", () => {
    switchView("files");
    $("#gedcom-file").focus();
  });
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
    if (!query) rememberPeople(data.items);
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
          dataset: { id: person.id },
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

// -------------------------------------------------------- people directory

function rememberPeople(people) {
  state.peopleDirectory = people;
  const options = $("#people-options");
  if (!options) return;
  options.replaceChildren();
  for (const person of people) {
    options.append(
      node("option", {
        value: person.id,
        label: `${person.name} · ${person.id}`,
      })
    );
  }
}

function resolvePersonInput(value, label) {
  const text = String(value || "").trim();
  if (!text) throw new Error(`${label} est nécessaire.`);
  const exact = state.peopleDirectory.find((person) => person.id === text);
  if (exact) return exact.id;
  const matches = state.peopleDirectory.filter(
    (person) => person.name.trim().toLowerCase() === text.toLowerCase()
  );
  if (matches.length === 1) return matches[0].id;
  if (matches.length > 1) {
    throw new Error(
      `${label} est ambigu : ${matches
        .map((person) => `${person.name} (${person.id})`)
        .join(", ")}. Utilisez un identifiant.`
    );
  }
  if (!/\s/.test(text)) return text;
  throw new Error(`${label} introuvable : « ${text} ».`);
}

async function loadPerson(id, { treeDepth = 3, section = null } = {}) {
  state.selected = id;
  for (const card of document.querySelectorAll(".person-card")) {
    card.classList.toggle("is-active", card.dataset.id === id);
  }
  const detail = $("#person-detail");
  detail.replaceChildren(node("p", { class: "empty" }, "Chargement de la fiche…"));
  try {
    const [person, tree] = await Promise.all([
      api(`/api/people/${encodeURIComponent(id)}`),
      api(`/api/people/${encodeURIComponent(id)}/tree?depth=${treeDepth}`).catch(() => null),
    ]);
    if (state.selected !== id) return;
    state.person = person;
    renderPerson(person, tree);
    if (section && state.view === "people") $(`#person-${section}`).focus();
  } catch (error) {
    if (state.selected === id) failure(detail, error);
  }
}

function sectionTitle(title) {
  return node("h3", { class: "section-title", text: title });
}


async function apiUpload(path, formData) {
  if (!state.writeToken) await acquireWriteToken();
  if (!state.writeToken) throw new Error("jeton d’écriture indisponible");
  const response = await fetch(path, {
    method: "POST",
    headers: {
      Accept: "application/json",
      "X-Genea-Write": state.writeToken,
    },
    body: formData,
  });
  return readJson(response);
}

async function submitMediaUpload(event, personId) {
  event.preventDefault();
  const form = event.currentTarget;
  const input = form.querySelector('input[type="file"]');
  const caption = form.querySelector('input[name="caption"]').value.trim();
  const file = input.files && input.files[0];
  if (!file) {
    notify("Choisissez un fichier image ou PDF à proposer.", "error");
    return;
  }
  if (file.size > 32 * 1024 * 1024) {
    notify("Le média dépasse la limite de 32 Mio.", "error");
    return;
  }
  const data = new FormData();
  data.append("file", file, file.name);
  const params = new URLSearchParams({
    target_kind: "person",
    target_id: personId,
    kind: file.type === "application/pdf" ? "document_scan" : "photograph",
  });
  if (caption) params.set("caption", caption);
  try {
    const view = await apiUpload(`/api/media/propose?${params.toString()}`, data);
    const approval = document.body.classList.contains("companion")
      ? `tapez /accepter ${view.proposal.id} dans le terminal pour l’associer`
      : "acceptez la proposition pour l’associer";
    notify(`Média « ${file.name} » mis en attente · ${approval}.`, "ok");
    form.reset();
    refreshPendingCount();
    if (state.view === "proposals") loadProposals();
    return view;
  } catch (error) {
    notify(`Téléversement impossible : ${error.message}`, "error");
  }
}

function mediaUploadForm(personId) {
  const file = node("input", {
    type: "file",
    name: "file",
    accept: "image/jpeg,image/png,image/gif,image/webp,application/pdf",
    required: "required",
  });
  const caption = node("input", {
    type: "text",
    name: "caption",
    maxlength: "500",
    placeholder: "Légende (facultatif)",
  });
  const form = node(
    "form",
    { class: "media-upload" },
    node("strong", { text: "Proposer un média" }),
    file,
    caption,
    node("button", { class: "btn", type: "submit", text: "Téléverser en attente" }),
    node("small", {
      class: "muted",
      text: "JPEG, PNG, GIF, WebP ou PDF · 32 Mio maximum · aucune association avant confirmation.",
    })
  );
  form.addEventListener("submit", (event) => submitMediaUpload(event, personId));
  return form;
}


function personDisplayName(person) {
  const primary = person.names.find((name) => name.is_primary) || person.names[0];
  return person.display_name || (primary && primary.value) || person.id;
}

async function proposePersonUpdate(event, person) {
  event.preventDefault();
  const form = event.currentTarget;
  const name = form.querySelector('[name="name"]').value.trim();
  if (!name) {
    notify("Le nom principal est nécessaire.", "error");
    return;
  }
  const selectedSex = form.querySelector('[name="sex"]').value || null;
  // `Sex::Other` is serialized as an object and is not editable in this small
  // form. Preserve it instead of silently erasing an imported value; ordinary
  // female/male/intersex values can still be cleared explicitly.
  const sex = selectedSex || (person.sex && typeof person.sex === "object" ? person.sex : null);
  const notes = form.querySelector('[name="notes"]').value.trim() || null;
  const names = person.names.map((existing) => ({ ...existing }));
  const primaryIndex = names.findIndex((existing) => existing.is_primary);
  if (primaryIndex >= 0) {
    names[primaryIndex] = { ...names[primaryIndex], value: name };
  } else {
    names.unshift({ value: name, kind: "birth", is_primary: true });
  }
  const mutation = {
    type: "update_person",
    command: {
      id: person.id,
      expected_revision: person.revision,
      changes: {
        names,
        sex,
        notes,
      },
    },
  };
  try {
    await apiSend("/api/proposals", "POST", {
      mutation,
      rationale: `Modification de « ${personDisplayName(person)} » proposée depuis la fiche web.`,
    });
    notify("Modification proposée ; acceptez-la dans l’onglet Propositions.", "ok");
    refreshPendingCount();
  } catch (error) {
    notify(`Modification impossible : ${error.message}`, "error");
  }
}

async function proposePersonDelete(person) {
  await proposeArchive(
    "person",
    person.id,
    person.revision,
    personDisplayName(person)
  );
}

function personAdministration(person) {
  const primary = person.names.find((name) => name.is_primary) || person.names[0] || { value: "" };
  const sexValue = typeof person.sex === "string" ? person.sex : "";
  const form = node(
    "form",
    { class: "media-upload person-admin" },
    node("strong", { text: "Corriger ou supprimer" }),
    node("input", { type: "text", name: "name", value: primary.value, required: "required" }),
    node(
      "select",
      { name: "sex" },
      node("option", { value: "", text: "Sexe non précisé" }),
      node("option", { value: "female", text: "Femme" }),
      node("option", { value: "male", text: "Homme" }),
      node("option", { value: "intersex", text: "Intersexe" })
    ),
    node("textarea", { name: "notes", rows: "2", placeholder: "Notes" }, person.notes || ""),
    node(
      "div",
      { class: "proposal-actions" },
      node("button", { class: "btn", type: "submit", text: "Proposer la correction" }),
      node("button", {
        class: "btn btn-reject",
        type: "button",
        text: "Proposer l’archivage",
        onclick: () => proposePersonDelete(person),
      })
    ),
    node("small", {
      class: "muted",
      text: `Révision ${person.revision}. Rien n’est appliqué sans confirmation. L’archivage masque la personne et ses liens sans détruire les données.`,
    })
  );
  form.querySelector('select[name="sex"]').value = ["female", "male", "intersex"].includes(sexValue) ? sexValue : "";
  form.addEventListener("submit", (event) => proposePersonUpdate(event, person));
  return form;
}

function calendarDateText(date) {
  if (!date) return "";
  let text = String(date.year);
  if (date.month) {
    text += `-${String(date.month).padStart(2, "0")}`;
    if (date.day) text += `-${String(date.day).padStart(2, "0")}`;
  }
  return text;
}

function dateInputValue(date) {
  if (!date) return "";
  if (date.original) return date.original;
  const from = calendarDateText(date.from);
  const to = calendarDateText(date.to);
  switch (date.qualifier) {
    case "about": return `vers ${from}`;
    case "before": return `avant ${from}`;
    case "after": return `après ${from}`;
    case "between": return to ? `entre ${from} et ${to}` : `après ${from}`;
    default: return from;
  }
}

function inlineEditor(summary, form) {
  return node(
    "details",
    { class: "inline-editor" },
    node("summary", { text: summary }),
    form
  );
}

function archiveButton(kind, entity, label) {
  return node("button", {
    class: "btn btn-reject btn-small",
    type: "button",
    text: "Archiver…",
    onclick: () => proposeArchive(kind, entity.id, entity.revision, label),
  });
}

function editorActions() {
  return node(
    "div",
    { class: "proposal-actions" },
    node("button", { class: "btn", type: "submit", text: "Proposer la correction" })
  );
}

async function submitEntityUpdate(event, mutation, label) {
  event.preventDefault();
  await proposeMutation(
    mutation,
    `Correction de « ${label} » proposée depuis l’interface web.`,
    "Correction proposée ; acceptez-la dans l’onglet Propositions."
  );
}

function eventEditor(event) {
  const form = node(
    "form",
    { class: "inline-form" },
    node("label", {}, node("span", { text: "Date" }),
      node("input", { type: "text", name: "date", value: dateInputValue(event.date), placeholder: "vers 1900, 1900-05-12…" })),
    node("label", {}, node("span", { text: "Lieu" }),
      node("input", { type: "text", name: "place", value: event.place ? event.place.name : "" })),
    node("label", {}, node("span", { text: "Description" }),
      node("textarea", { name: "description", rows: "2" }, event.description || "")),
    editorActions()
  );
  form.addEventListener("submit", (submit) => {
    const date = form.querySelector('[name="date"]').value.trim() || null;
    const place = form.querySelector('[name="place"]').value.trim() || null;
    const description = form.querySelector('[name="description"]').value.trim() || null;
    submitEntityUpdate(submit, {
      type: "update_event",
      command: {
        id: event.id,
        expected_revision: event.revision,
        changes: {
          kind: event.kind,
          date,
          place,
          participants: event.participants,
          description,
        },
      },
    }, eventLabel(event.kind));
  });
  return inlineEditor("Corriger date, lieu ou description", form);
}

function relationshipEditor(relationship) {
  const form = node(
    "form",
    { class: "inline-form" },
    node("label", {}, node("span", { text: "Début" }),
      node("input", { type: "text", name: "start", value: dateInputValue(relationship.start_date) })),
    node("label", {}, node("span", { text: "Fin" }),
      node("input", { type: "text", name: "end", value: dateInputValue(relationship.end_date) })),
    node("label", {}, node("span", { text: "Notes" }),
      node("textarea", { name: "notes", rows: "2" }, relationship.notes || "")),
    editorActions()
  );
  form.addEventListener("submit", (submit) => {
    submitEntityUpdate(submit, {
      type: "update_relationship",
      command: {
        id: relationship.id,
        expected_revision: relationship.revision,
        changes: {
          kind: relationship.kind,
          participants: relationship.participants,
          start_date: form.querySelector('[name="start"]').value.trim() || null,
          end_date: form.querySelector('[name="end"]').value.trim() || null,
          notes: form.querySelector('[name="notes"]').value.trim() || null,
        },
      },
    }, relationshipLabel(relationship.kind));
  });
  return inlineEditor("Corriger dates ou notes", form);
}

function assertionEditor(assertion) {
  const status = node(
    "select",
    { name: "status" },
    node("option", { value: "documented", text: "Documenté" }),
    node("option", { value: "hypothetical", text: "Hypothèse" }),
    node("option", { value: "disputed", text: "Contesté" }),
    node("option", { value: "refuted", text: "Réfuté" }),
    node("option", { value: "uncertain", text: "Incertain" })
  );
  status.value = typeof assertion.status === "string" ? assertion.status : "uncertain";
  const form = node(
    "form",
    { class: "inline-form" },
    node("label", {}, node("span", { text: "Proposition" }),
      node("textarea", { name: "proposition", rows: "3", required: "required" }, assertion.proposition)),
    node("label", {}, node("span", { text: "Statut" }), status),
    node("label", {}, node("span", { text: "Confiance (1 à 100, facultatif)" }),
      node("input", { type: "number", name: "confidence", min: "1", max: "100", value: assertion.confidence || "" })),
    editorActions()
  );
  form.addEventListener("submit", (submit) => {
    const confidenceText = form.querySelector('[name="confidence"]').value.trim();
    submitEntityUpdate(submit, {
      type: "update_assertion",
      command: {
        id: assertion.id,
        expected_revision: assertion.revision,
        changes: {
          subject: assertion.subject,
          proposition: form.querySelector('[name="proposition"]').value.trim(),
          status: status.value,
          source_ids: assertion.source_ids,
          author: assertion.author,
          confidence: confidenceText ? Number(confidenceText) : null,
        },
      },
    }, `assertion ${assertion.id}`);
  });
  return inlineEditor("Corriger la proposition ou le statut", form);
}

function mediaEditor(media) {
  const form = node(
    "form",
    { class: "inline-form" },
    node("label", {}, node("span", { text: "Nom de fichier" }),
      node("input", { type: "text", name: "file_name", required: "required", value: media.file_name })),
    node("label", {}, node("span", { text: "Légende" }),
      node("textarea", { name: "caption", rows: "2" }, media.caption || "")),
    editorActions(),
    node("small", { class: "muted", text: "Les octets, le type MIME et l’empreinte ne sont pas modifiables." })
  );
  form.addEventListener("submit", (submit) => {
    submitEntityUpdate(submit, {
      type: "update_media",
      command: {
        id: media.id,
        expected_revision: media.revision,
        changes: {
          kind: media.kind,
          file_name: form.querySelector('[name="file_name"]').value.trim(),
          caption: form.querySelector('[name="caption"]').value.trim() || null,
        },
      },
    }, media.file_name);
  });
  return inlineEditor("Corriger le nom ou la légende", form);
}

function sourceEditor(source) {
  const input = (name, value, placeholder = "") => node("input", {
    type: "text",
    name,
    value: value || "",
    placeholder,
  });
  const form = node(
    "form",
    { class: "inline-form" },
    node("label", {}, node("span", { text: "Titre" }), input("title", source.title)),
    node("label", {}, node("span", { text: "Cote d’archive" }), input("archive_reference", source.archive_reference)),
    node("label", {}, node("span", { text: "Dépôt" }), input("repository", source.repository)),
    node("label", {}, node("span", { text: "URL" }), input("url", source.url, "https://…")),
    node("label", {}, node("span", { text: "Description" }),
      node("textarea", { name: "description", rows: "2" }, source.description || "")),
    node("label", {}, node("span", { text: "Notes de consultation" }),
      node("textarea", { name: "consultation_notes", rows: "2" }, source.consultation_notes || "")),
    editorActions()
  );
  form.addEventListener("submit", (submit) => {
    const text = (name) => form.querySelector(`[name="${name}"]`).value.trim() || null;
    submitEntityUpdate(submit, {
      type: "update_source",
      command: {
        id: source.id,
        expected_revision: source.revision,
        changes: {
          kind: source.kind,
          title: form.querySelector('[name="title"]').value.trim(),
          archive_reference: text("archive_reference"),
          repository: text("repository"),
          description: text("description"),
          url: text("url"),
          consultation_notes: text("consultation_notes"),
        },
      },
    }, source.title);
  });
  return inlineEditor("Corriger la source", form);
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
    node("div", {}, node("h2", { text: personDisplayName(person) }), node("p", { class: "muted", text: person.id })),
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

  const fragments = [header, metadata, personAdministration(person)];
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
          participants ? node("small", { text: participants }) : null,
          node(
            "div",
            { class: "entry-actions" },
            eventEditor(event),
            archiveButton("event", event, eventLabel(event.kind))
          )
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
          node("small", { text: view.relationship.id }),
          node(
            "div",
            { class: "entry-actions" },
            relationshipEditor(view.relationship),
            archiveButton("relationship", view.relationship, relationshipLabel(view.relationship.kind))
          )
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
          node("small", { text: `${assertion.source_ids.length} source(s) · confiance ${assertion.confidence == null ? "non renseignée" : `${assertion.confidence} %`}` }),
          node(
            "div",
            { class: "entry-actions" },
            assertionEditor(assertion),
            archiveButton("assertion", assertion, assertion.id)
          )
        )
      );
    }
    fragments.push(assertions);
  }

  fragments.push(node("h3", { id: "person-media", class: "section-title", tabindex: "-1" }, "Médias"));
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
          node("div", { text: `${typeof media.kind === "string" ? media.kind : "média"} · ${media.byte_size} octets` }),
          node(
            "div",
            { class: "entry-actions" },
            mediaEditor(media),
            archiveButton("media", media, media.file_name)
          )
        )
      );
      grid.append(figure);
    }
    fragments.push(grid);
  }
  fragments.push(mediaUploadForm(person.id));

  fragments.push(node("h3", { id: "person-tree", class: "section-title", tabindex: "-1" }, "Arbre"));
  if (tree) {
    fragments.push(renderTree(tree));
  } else {
    fragments.push(node("p", { class: "empty" }, "Arbre indisponible pour cette personne."));
  }

  container.replaceChildren(...fragments);
}

function kindLabel(kind, fallback) {
  if (typeof kind === "string") return kind;
  if (kind && typeof kind === "object") {
    const [name, payload] = Object.entries(kind)[0] || [fallback, null];
    return payload && payload !== name ? `${name} (${payload})` : name;
  }
  return fallback;
}

const eventLabel = (kind) => kindLabel(kind, "événement");
const relationshipLabel = (kind) => kindLabel(kind, "relation");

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
          source.description ? node("p", { text: source.description }) : null,
          node("small", { class: "muted", text: `${source.id} · révision ${source.revision}` }),
          node(
            "div",
            { class: "entry-actions" },
            sourceEditor(source),
            archiveButton("source", source, source.title)
          )
        )
      );
    }
  } catch (error) {
    failure(container, error);
  }
}

// -------------------------------------------------------- mutation helpers

async function proposeMutation(mutation, rationale, successMessage) {
  try {
    await apiSend("/api/proposals", "POST", { mutation, rationale });
    notify(successMessage, "ok");
    refreshPendingCount();
    return true;
  } catch (error) {
    notify(`Proposition impossible : ${error.message}`, "error");
    return false;
  }
}

const kindLabels = {
  person: "personne",
  event: "événement",
  relationship: "relation",
  source: "source",
  assertion: "assertion",
  media: "média",
};

async function proposeArchive(kind, id, revision, label) {
  const kindLabel = kindLabels[kind] || kind;
  if (!window.confirm(
    `Proposer l’archivage de « ${label} » ?

` +
    "La ligne sera masquée de l’espace de travail, sans suppression physique. " +
    "Elle restera restaurable depuis la corbeille après confirmation."
  )) {
    return;
  }
  const reason = window.prompt("Motif d’archivage (facultatif) :", "correction ou doublon");
  if (reason === null) return;
  await proposeMutation(
    {
      type: "archive_entity",
      command: {
        kind,
        id,
        expected_revision: revision,
        reason: reason.trim() || null,
      },
    },
    `Archivage de ${kindLabel} « ${label} » proposé depuis l’interface web.`,
    "Archivage proposé ; acceptez-le dans l’onglet Propositions."
  );
}

async function proposePurge(entry) {
  const label = entry.title || entry.id;
  const purged = await proposeMutation(
    {
      type: "purge_entity",
      command: {
        kind: entry.kind,
        id: entry.id,
        expected_revision: entry.revision,
      },
    },
    `Purge définitive de « ${label} » demandée depuis la corbeille.`,
    "Purge proposée ; confirmez-la en saisissant PURGER dans l’onglet Propositions."
  );
  if (purged) switchView("proposals");
}

async function proposeRestore(entry) {
  const label = entry.title || entry.id;
  if (!window.confirm(`Proposer la restauration de « ${label} » ?`)) return;
  const restored = await proposeMutation(
    {
      type: "restore_entity",
      command: {
        kind: entry.kind,
        id: entry.id,
        expected_revision: entry.revision,
      },
    },
    `Restauration de « ${label} » demandée depuis la corbeille.`,
    "Restauration proposée ; acceptez-la dans l’onglet Propositions."
  );
  if (restored) switchView("proposals");
}

// --------------------------------------------------------------------- trash

async function loadTrash() {
  const container = $("#trash");
  container.replaceChildren(node("p", { class: "empty" }, "Chargement…"));
  try {
    const data = await api("/api/trash?limit=300");
    container.replaceChildren();
    if (data.items.length === 0) {
      container.append(node("p", { class: "empty" }, "La corbeille est vide."));
      return;
    }
    for (const entry of data.items) {
      const kindLabel = kindLabels[entry.kind] || entry.kind;
      const restore = node("button", {
        class: "btn",
        type: "button",
        text: "Proposer la restauration",
        onclick: () => proposeRestore(entry),
      });
      const purge = node("button", {
        class: "btn btn-reject",
        type: "button",
        text: "Proposer la purge…",
        onclick: () => proposePurge(entry),
      });
      container.append(
        node(
          "article",
          { class: "card" },
          node(
            "div",
            { class: "detail-head" },
            node("h3", { text: entry.title || entry.id }),
            node("span", { class: "status", text: kindLabel })
          ),
          node("p", { class: "muted", text: `${entry.id} · révision ${entry.revision}` }),
          entry.archive_reason ? node("p", { text: `Motif : ${entry.archive_reason}` }) : null,
          node("p", { class: "muted", text: `Archivé le ${entry.archived_at}` }),
          node("div", { class: "actions" }, restore, purge)
        )
      );
    }
  } catch (error) {
    failure(container, error);
  }
}

// ----------------------------------------------------------------- proposals

const mutationLabels = {
  create_person: "création de personne",
  create_relationship: "création de relation",
  create_event: "création d’événement",
  create_source: "création de source",
  create_assertion: "création d’assertion",
  create_media: "ajout de média",
  update_person: "modification de personne",
  update_event: "modification d’événement",
  update_relationship: "modification de relation",
  update_source: "modification de source",
  update_assertion: "modification d’assertion",
  update_media: "modification de média",
  archive_entity: "archivage",
  restore_entity: "restauration",
  purge_entity: "purge définitive",
  delete_person: "archivage de personne",
};

function mutationLabel(mutation) {
  const code = mutation && mutation.type;
  return mutationLabels[code] || code || "inconnue";
}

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
          node("p", { class: "muted", text: `Mutation : ${mutationLabel(view.mutation)}` }),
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

function proposalActions(view, onDecided) {
  const id = view.proposal.id;
  const actions = node("div", { class: "proposal-actions" });
  const accept = node("button", { class: "btn btn-accept", type: "button", text: "Accepter" });
  const reject = node("button", { class: "btn btn-reject", type: "button", text: "Rejeter" });
  accept.addEventListener("click", () => {
    let confirmation;
    if (view.mutation && view.mutation.type === "purge_entity") {
      confirmation = window.prompt(
        `${view.proposal.title}.\n\n` +
          "Cette action efface physiquement la ligne de la base actuelle et ne peut pas être annulée. " +
          "Les sauvegardes antérieures ne sont pas modifiées.\n\n" +
          "Saisissez exactement PURGER pour appliquer la purge :"
      );
      if (confirmation === null) return;
      if (confirmation.trim() !== "PURGER") {
        window.alert("Purge annulée : il faut saisir exactement PURGER.");
        return;
      }
    }
    decideProposal(id, "accept", onDecided, confirmation);
  });
  reject.addEventListener("click", () => decideProposal(id, "reject", onDecided));
  actions.append(accept, reject);
  return actions;
}

async function decideProposal(id, decision, onDecided, confirmation) {
  try {
    await apiSend(
      `/api/proposals/${encodeURIComponent(id)}/${decision}`,
      "POST",
      confirmation === undefined ? undefined : { confirmation: confirmation.trim() }
    );
    notify(
      decision === "accept"
        ? "Proposition acceptée : la mutation est appliquée."
        : "Proposition rejetée : rien n'a été écrit.",
      "ok"
    );
    if (typeof onDecided === "function") onDecided(decision);
    loadProposals();
    loadStats();
    refreshPendingCount();
  } catch (error) {
    notify(`Décision impossible : ${error.message}`, "error");
  }
}

// ------------------------------------------------------ proposal forms

const relationKinds = {
  parent_child: [
    ["biological", "Biologique"],
    ["adoptive", "Adoptive"],
    ["step", "Belle-filiation"],
    ["foster", "Accueil"],
    ["guardian", "Tutelle"],
    ["unknown", "Nature inconnue"],
  ],
  spousal: [
    ["marriage", "Mariage"],
    ["civil_union", "Union civile"],
    ["partnership", "Partenariat"],
    ["informal", "Union libre"],
    ["unknown", "Nature inconnue"],
  ],
  sibling: [
    ["full", "Germains"],
    ["half", "Demi-frères/sœurs"],
    ["adoptive", "Adoptive"],
    ["step", "Belle-fratrie"],
    ["unknown", "Nature inconnue"],
  ],
};

const relationHelp = {
  parent_child: "La personne A est le parent, la personne B l’enfant.",
  spousal: "Les personnes A et B sont les deux conjoint·s.",
  sibling: "Les personnes A et B sont les deux membres de la fratrie.",
};

function updateRelationKinds() {
  const family = $("#relation-family").value;
  const select = $("#relation-kind");
  const previous = select.value;
  select.replaceChildren();
  for (const [value, label] of relationKinds[family]) {
    select.append(node("option", { value, text: label }));
  }
  if (relationKinds[family].some(([value]) => value === previous)) {
    select.value = previous;
  }
  $("#relation-help").textContent = relationHelp[family];
}

function updateProposalGroup() {
  const kind = $("#proposal-kind").value;
  for (const group of document.querySelectorAll("[data-proposal-group]")) {
    group.hidden = group.dataset.proposalGroup !== kind;
  }
}

function updateCustomKinds() {
  $("#event-custom-wrap").hidden = $("#event-kind").value !== "custom";
  $("#source-custom-wrap").hidden = $("#source-kind").value !== "custom";
}

function optionalText(selector) {
  const value = $(selector).value.trim();
  return value || null;
}

function buildRelationshipMutation() {
  const family = $("#relation-family").value;
  const left = resolvePersonInput($("#relation-person-a").value, "La personne A");
  const right = resolvePersonInput($("#relation-person-b").value, "La personne B");
  if (left === right) {
    throw new Error("Les deux personnes d’une relation doivent être différentes.");
  }
  const roles = {
    parent_child: ["parent", "child"],
    spousal: ["spouse", "spouse"],
    sibling: ["sibling", "sibling"],
  }[family];
  return {
    type: "create_relationship",
    command: {
      kind: { type: family, kind: $("#relation-kind").value },
      participants: [
        { person_id: left, role: roles[0] },
        { person_id: right, role: roles[1] },
      ],
      start_date: optionalText("#relation-start"),
      end_date: optionalText("#relation-end"),
      notes: optionalText("#relation-notes"),
    },
  };
}

function buildEventMutation() {
  const selectedKind = $("#event-kind").value;
  const kind =
    selectedKind === "custom"
      ? { custom: $("#event-custom-kind").value.trim() }
      : selectedKind;
  if (selectedKind === "custom" && !kind.custom) {
    throw new Error("Le type d’événement personnalisé est nécessaire.");
  }
  const main = resolvePersonInput($("#event-person-1").value, "Le participant principal");
  const participants = [{ person_id: main, role: $("#event-role-1").value }];
  const secondText = $("#event-person-2").value.trim();
  if (secondText) {
    const second = resolvePersonInput(secondText, "Le second participant");
    if (second === main) {
      throw new Error("Un participant ne peut pas apparaître deux fois dans le même événement.");
    }
    participants.push({ person_id: second, role: $("#event-role-2").value });
  }
  return {
    type: "create_event",
    command: {
      kind,
      date: optionalText("#event-date"),
      place: optionalText("#event-place"),
      participants,
      description: optionalText("#event-description"),
    },
  };
}

function buildSourceMutation() {
  const selectedKind = $("#source-kind").value;
  const kind =
    selectedKind === "custom"
      ? { other: $("#source-custom-kind").value.trim() }
      : selectedKind;
  if (selectedKind === "custom" && !kind.other) {
    throw new Error("Le type de source personnalisé est nécessaire.");
  }
  const title = $("#source-title").value.trim();
  if (!title) {
    throw new Error("Le titre de la source est nécessaire.");
  }
  return {
    type: "create_source",
    command: {
      kind,
      title,
      archive_reference: optionalText("#source-archive"),
      repository: optionalText("#source-repository"),
      description: optionalText("#source-description"),
      url: optionalText("#source-url"),
      consultation_notes: optionalText("#source-consultation"),
    },
  };
}


function buildAssertionMutation() {
  const person = resolvePersonInput($("#assertion-person").value, "La personne concernée");
  const proposition = $("#assertion-proposition").value.trim();
  if (!proposition) {
    throw new Error("La proposition de l’assertion est nécessaire.");
  }
  const confidenceText = $("#assertion-confidence").value.trim();
  let confidence = null;
  if (confidenceText) {
    confidence = Number(confidenceText);
    if (!Number.isInteger(confidence) || confidence < 1 || confidence > 100) {
      throw new Error("La confiance doit être un entier entre 1 et 100.");
    }
  }
  const sourceIds = $("#assertion-sources")
    .value.split(",")
    .map((value) => value.trim())
    .filter(Boolean);
  return {
    type: "create_assertion",
    command: {
      subject: { kind: "person", id: person },
      proposition,
      status: $("#assertion-status").value,
      source_ids: sourceIds,
      author: null,
      confidence,
    },
  };
}

function buildProposal(kind) {
  if (kind === "person") {
    const name = $("#proposal-name").value.trim();
    if (!name) throw new Error("Un nom est nécessaire pour proposer une personne.");
    return {
      mutation: {
        type: "create_person",
        command: {
          names: [{ value: name, kind: "birth", is_primary: true }],
          sex: $("#proposal-sex").value || null,
          notes: optionalText("#proposal-notes"),
        },
      },
      title: `Personne « ${name} »`,
    };
  }
  if (kind === "relationship") {
    return {
      mutation: buildRelationshipMutation(),
      title: "Relation",
    };
  }
  if (kind === "event") {
    return {
      mutation: buildEventMutation(),
      title: "Événement",
    };
  }
  if (kind === "source") {
    const mutation = buildSourceMutation();
    return {
      mutation,
      title: `Source « ${mutation.command.title} »`,
    };
  }
  if (kind === "assertion") {
    const mutation = buildAssertionMutation();
    return {
      mutation,
      title: "Assertion",
    };
  }
  throw new Error("Type de proposition inconnu.");
}

async function submitProposal(event) {
  event.preventDefault();
  const kind = $("#proposal-kind").value;
  try {
    const proposal = buildProposal(kind);
    const rationale =
      $("#proposal-rationale").value.trim() ||
      `${proposal.title} proposé depuis l’interface web locale.`;
    const view = await apiSend("/api/proposals", "POST", {
      mutation: proposal.mutation,
      rationale,
    });
    notify(`Proposition « ${view.proposal.title} » créée ; elle attend votre confirmation.`);
    $("#proposal-form").reset();
    updateRelationKinds();
    updateCustomKinds();
    updateProposalGroup();
    loadProposals();
    refreshPendingCount();
  } catch (error) {
    notify(`Proposition impossible : ${error.message}`, "error");
  }
}

function updateProposalBadge(count) {
  const badge = $("#proposal-count");
  badge.textContent = String(count);
  badge.hidden = count === 0;
}

// --------------------------------------------------------------------- chat

function conversationTitle(conversation) {
  const date = new Date(conversation.updated_at || conversation.created_at);
  const stamp = Number.isNaN(date.getTime()) ? "" : ` · ${date.toLocaleString("fr-FR")}`;
  return `${conversation.title || "Conversation"}${stamp}`;
}

async function loadConversations() {
  const select = $("#chat-conversations");
  if (!select) return;
  try {
    const page = await api("/api/conversations?limit=100");
    const items = page.items || [];
    state.chat.conversations = items;
    const current = state.chat.conversationId || "";
    select.replaceChildren(node("option", { value: "" }, "Nouvelle conversation"));
    for (const conversation of items) {
      select.append(
        node("option", { value: conversation.id }, conversationTitle(conversation))
      );
    }
    select.value = items.some((conversation) => conversation.id === current) ? current : "";
  } catch (error) {
    notify(`Conversations indisponibles : ${error.message}`, "error");
  }
}

async function loadConversation(id) {
  if (!id || state.chat.busy) return;
  state.chat.conversationId = id;
  state.chat.streamed = "";
  const log = $("#chat-log");
  log.replaceChildren(node("p", { class: "empty" }, "Chargement de la conversation…"));
  try {
    const detail = await api(`/api/conversations/${encodeURIComponent(id)}`);
    log.replaceChildren();
    let visible = 0;
    for (const message of detail.messages || []) {
      if (message.role !== "user" && message.role !== "assistant") continue;
      appendChatMessage(message.role, message.content);
      visible += 1;
    }
    if (visible === 0) {
      log.replaceChildren(
        node("p", { class: "empty" }, "Cette conversation ne contient aucun message visible.")
      );
    }
    $("#chat-conversations").value = id;
    $("#chat-status").textContent = "Conversation reprise.";
    scrollChat();
  } catch (error) {
    state.chat.conversationId = null;
    $("#chat-conversations").value = "";
    log.replaceChildren(
      node("p", { class: "error-box" }, `Impossible de reprendre la conversation : ${error.message}`)
    );
  }
}

function scrollChat() {
  const log = $("#chat-log");
  log.scrollTop = log.scrollHeight;
}

function appendChatMessage(role, text) {
  const log = $("#chat-log");
  const empty = log.querySelector(".empty");
  if (empty) empty.remove();
  const body = node("div", { class: "chat-body", text });
  const wrapper = node(
    "div",
    { class: `chat-message ${role}` },
    node("span", { class: "chat-role", text: role === "user" ? "Vous" : "Assistant" }),
    body
  );
  log.append(wrapper);
  scrollChat();
  return { wrapper, body };
}

function setChatBusy(busy) {
  state.chat.busy = busy;
  $("#chat-send").disabled = busy;
  $("#chat-status").textContent = busy ? "Réponse en cours…" : "Prêt.";
}

function renderChatProposals(proposals) {
  if (!proposals || proposals.length === 0) return;
  const box = node("div", { class: "chat-proposals" });
  box.append(
    node("p", { class: "muted", text: "Propositions créées par l’assistant, à confirmer :" })
  );
  for (const proposal of proposals) {
    const status = node("div", {
      class: "muted",
      text: `${proposal.status} · ${proposal.id}`,
    });
    const card = node(
      "div",
      { class: "chat-proposal" },
      node("strong", { text: proposal.title }),
      status
    );
    if (proposal.status === "pending") {
      card.append(
        proposalActions({ proposal }, (decision) => {
          status.textContent = `${decision === "accept" ? "accepted" : "rejected"} · ${proposal.id}`;
          const actions = card.querySelector(".proposal-actions");
          if (actions) actions.remove();
        })
      );
    }
    box.append(card);
  }
  $("#chat-log").append(box);
  scrollChat();
}

function renderChatViews(message, toolCalls) {
  const views = new Map();
  for (const { view } of toolCalls) {
    if (view) views.set(JSON.stringify(view), view);
  }
  if (!views.size) return;
  const labels = {
    search: "Ouvrir la recherche",
    person: "Voir la fiche",
    tree: "Voir l’arbre",
    timeline: "Voir la chronologie",
  };
  const actions = node("div", { class: "workspace-actions chat-views" });
  for (const view of views.values()) {
    actions.append(node("button", {
      class: "btn",
      type: "button",
      onClick: () => {
        if (view.kind === "search") {
          state.search = view.query;
          $("#people-search").value = view.query;
          switchView("people");
        } else if (view.kind === "timeline") {
          state.timelinePerson = view.person_id;
          switchView("timeline");
        } else {
          switchView("people");
          loadPerson(view.person_id, { treeDepth: view.depth, section: view.kind === "tree" ? "tree" : null });
        }
      },
    }, labels[view.kind]));
  }
  message.append(actions);
  scrollChat();
}

async function streamChat(payload, handlers) {
  if (!state.writeToken) await acquireWriteToken();
  if (!state.writeToken) throw new Error("jeton d’écriture indisponible");
  const response = await fetch("/api/chat", {
    method: "POST",
    headers: {
      Accept: "text/event-stream",
      "Content-Type": "application/json",
      "X-Genea-Write": state.writeToken,
    },
    body: JSON.stringify(payload),
  });
  if (!response.ok) {
    let message = `Erreur HTTP ${response.status}`;
    try {
      const error = await response.json();
      if (error && error.error) message = error.error;
    } catch {
      /* non-JSON error body */
    }
    throw new Error(message);
  }
  if (!response.body) throw new Error("flux de réponse indisponible");

  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";

  const dispatch = (block) => {
    let event = "message";
    const data = [];
    for (const line of block.split("\n")) {
      if (line.startsWith("event:")) event = line.slice(6).trim();
      else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
    }
    if (data.length === 0) return;
    let parsed;
    try {
      parsed = JSON.parse(data.join("\n"));
    } catch {
      parsed = { text: data.join("\n") };
    }
    if (typeof handlers[event] === "function") handlers[event](parsed);
  };

  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer = (buffer + decoder.decode(value, { stream: true })).replace(/\r\n/g, "\n");
    let index = buffer.indexOf("\n\n");
    while (index !== -1) {
      dispatch(buffer.slice(0, index));
      buffer = buffer.slice(index + 2);
      index = buffer.indexOf("\n\n");
    }
  }
  buffer = (buffer + decoder.decode()).replace(/\r\n/g, "\n").trim();
  if (buffer) dispatch(buffer);
}

async function submitChat(event) {
  event.preventDefault();
  const input = $("#chat-input");
  const message = input.value.trim();
  if (!message || state.chat.busy) return;
  input.value = "";
  appendChatMessage("user", message);
  const assistant = appendChatMessage("assistant", "");
  state.chat.streamed = "";
  setChatBusy(true);
  try {
    await streamChat(
      { message, conversation_id: state.chat.conversationId },
      {
        delta: (payload) => {
          const text = payload.text || "";
          state.chat.streamed += text;
          assistant.body.textContent += text;
          scrollChat();
        },
        done: (outcome) => {
          if (outcome.conversation_id) {
            state.chat.conversationId = outcome.conversation_id;
          }
          if (!state.chat.streamed && outcome.reply) {
            assistant.body.textContent = outcome.reply;
          }
          const proposals = outcome.proposals || [];
          renderChatViews(assistant.wrapper, outcome.tool_calls || []);
          renderChatProposals(proposals);
          if (proposals.length > 0) {
            notify(
              `${proposals.length} proposition(s) créée(s) ; confirmez-les dans l’onglet Propositions.`,
              "ok"
            );
          }
          refreshPendingCount();
          loadStats();
          if (state.view === "proposals") loadProposals();
          loadConversations();
        },
        error: (payload) => {
          const text = payload.error || "réponse interrompue";
          assistant.body.textContent = `Erreur : ${text}`;
          notify(`Assistant : ${text}`, "error");
          scrollChat();
        },
      }
    );
  } catch (error) {
    assistant.body.textContent = `Erreur : ${error.message}`;
    notify(`Assistant indisponible : ${error.message}`, "error");
    scrollChat();
  } finally {
    setChatBusy(false);
  }
}

function resetChat() {
  if (state.chat.busy) return;
  state.chat.conversationId = null;
  state.chat.streamed = "";
  $("#chat-conversations").value = "";
  $("#chat-log").replaceChildren(
    node("p", { class: "empty" }, "Posez une question sur vos données ou demandez une proposition.")
  );
  $("#chat-status").textContent = "Prêt.";
  $("#chat-input").focus();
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
    $("#first-run").hidden = stats.people !== 0 || !$("#demo-banner").hidden;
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

// Reconnection backs off exponentially and gives up after repeated failures,
// instead of hammering a server that is stopped or refuses the handshake.
const EVENTS_MAX_ATTEMPTS = 8;
let eventsFailures = 0;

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

  socket.addEventListener("open", () => {
    eventsFailures = 0;
    setLive("online", "Synchronisé");
  });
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
    state.socket = null;
    eventsFailures += 1;
    if (eventsFailures >= EVENTS_MAX_ATTEMPTS) {
      setLive("offline", "Temps réel arrêté : rechargez la page");
      return;
    }
    setLive("offline", "Hors ligne");
    setTimeout(connectEvents, Math.min(60000, 1500 * 2 ** eventsFailures));
  });
  socket.addEventListener("error", () => setLive("offline", "Hors ligne"));
}

// --------------------------------------------------------------------- boot

updateRelationKinds();
updateCustomKinds();
updateProposalGroup();

loadStats();
loadWorkspace();
refreshPendingCount();
loadPeople("");
connectEvents();
acquireWriteToken();

$("#proposal-form").addEventListener("submit", submitProposal);
$("#proposal-kind").addEventListener("change", updateProposalGroup);
$("#relation-family").addEventListener("change", updateRelationKinds);
$("#event-kind").addEventListener("change", updateCustomKinds);
$("#source-kind").addEventListener("change", updateCustomKinds);
$("#chat-form").addEventListener("submit", submitChat);
$("#chat-reset").addEventListener("click", resetChat);
$("#chat-conversations").addEventListener("change", (event) => {
  const id = event.target.value;
  if (id) loadConversation(id);
});
$("#chat-input").addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    $("#chat-form").requestSubmit();
  }
});
