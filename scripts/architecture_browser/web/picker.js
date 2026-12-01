"use strict";

function createQuickOpen(context, navigate) {
  const trigger = document.getElementById("quick-open");
  const dialog = document.getElementById("quick-dialog");
  const input = document.getElementById("quick-query");
  const list = document.getElementById("quick-results");
  const cache = new WeakMap();
  const labels = { tree: "Files", modules: "Modules", types: "Types", calls: "Calls" };
  const icons = { File: "▤", Module: "⬡", Struct: "▦", Enum: "⋮", Trait: "◇", Function: "ƒ", Method: "ƒ·" };
  let source, options, active;
  trigger.querySelector("kbd").textContent = /Mac/i.test(navigator.platform) ? "⌘ K" : "Ctrl K";

  function index(inventory) {
    if (cache.has(inventory)) return cache.get(inventory);
    const items = [];
    function add(view, id, name, path, kind) {
      items.push({ view, id, name, path, kind, key: name.toLowerCase(), text: (name + " " + path + " " + kind).toLowerCase() });
    }
    function visit(node) {
      if (node.children) Object.values(node.children).forEach(visit);
      else if (node.kind === "file") add("tree", node.path, node.name, node.path, "File");
    }
    visit(inventory.root);
    for (const view of ["modules", "types", "calls"]) {
      for (const node of inventory.rust_graphs?.[view]?.nodes || []) {
        const kind = view === "modules" ? "Module" : view === "types" ? node.kind :
          node.name.includes("::") ? "Method" : "Function";
        add(view, node.id, node.qualified_name || node.name, node.path, kind);
      }
    }
    cache.set(inventory, items);
    return items;
  }

  function highlight(i) {
    options[active]?.row.setAttribute("aria-selected", "false");
    active = i;
    const row = options[i]?.row;
    if (!row) return input.removeAttribute("aria-activedescendant");
    row.setAttribute("aria-selected", "true");
    input.setAttribute("aria-activedescendant", row.id);
    row.scrollIntoView({ block: "nearest" });
  }

  function choose(i) {
    const item = options[i]?.item;
    if (!item) return;
    dialog.close();
    navigate(item, source.side);
  }

  function render() {
    const query = input.value.trim().toLowerCase();
    const terms = query.split(/\s+/).filter(Boolean);
    const groups = new Map(Object.keys(labels).map(view => [view, []]));
    for (const item of index(source.inventory)) {
      if (!terms.every(term => item.text.includes(term))) continue;
      const leaf = item.key.split("::").at(-1);
      const score = !query ? 0 : leaf === query ? 4 : leaf.startsWith(query) ? 3 : item.key.includes(query) ? 2 : 1;
      groups.get(item.view).push({ item, score });
    }
    for (const hits of groups.values()) hits.sort((a, b) => b.score - a.score);
    const ranked = [...groups].filter(([, hits]) => hits.length).sort(([a, x], [b, y]) =>
      y[0].score - x[0].score || Number(b === source.view) - Number(a === source.view));
    options = [];
    active = -1;
    list.replaceChildren();
    for (const [view, hits] of ranked) {
      const group = document.createElement("section");
      group.setAttribute("role", "group");
      group.setAttribute("aria-label", labels[view]);
      const heading = document.createElement("h2");
      heading.textContent = labels[view];
      group.append(heading);
      for (const { item } of hits.slice(0, 40)) {
        const i = options.length;
        const row = document.createElement("div");
        row.id = "quick-option-" + i;
        row.setAttribute("role", "option");
        row.setAttribute("aria-label", item.kind + " " + item.name + " " + item.path);
        row.title = item.kind + " · " + item.path;
        const icon = document.createElement("b");
        icon.textContent = icons[item.kind] || "T";
        icon.className = "quick-icon " + view;
        const name = document.createElement("span");
        name.textContent = item.name;
        const path = document.createElement("small");
        path.textContent = item.path;
        row.append(icon, name, path);
        row.onclick = () => choose(i);
        group.append(row);
        options.push({ item, row });
      }
      list.append(group);
    }
    document.getElementById("quick-empty").hidden = Boolean(options.length);
    list.scrollTop = 0;
    highlight(0);
  }

  function open() {
    if (dialog.open) return;
    source = context();
    input.value = "";
    dialog.showModal();
    render();
    input.focus();
  }
  trigger.onclick = open;
  input.oninput = render;
  document.addEventListener("keydown", event => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
      event.preventDefault();
      open();
    }
  });
  input.onkeydown = event => {
    if (event.key === "Escape") {
      event.preventDefault();
      dialog.close();
      return;
    }
    if (!options.length) return;
    if (event.key === "Enter") choose(active);
    else if (event.key === "ArrowDown") highlight((active + 1) % options.length);
    else if (event.key === "ArrowUp") highlight((active - 1 + options.length) % options.length);
    else return;
    event.preventDefault();
  };
  dialog.onclick = event => {
    if (event.target === dialog) dialog.close();
  };
}
