"use strict";

function createNavigationHistory(capture, restore) {
  let timer;
  let restoring = false;

  function save(replace) {
    clearTimeout(timer);
    if (restoring) return;
    const state = capture();
    if (JSON.stringify(history.state?.architectureView) === JSON.stringify(state)) return;
    const entry = { architectureView: state };
    if (replace) history.replaceState(entry, "");
    else history.pushState(entry, "");
  }

  function revisit(entry) {
    clearTimeout(timer);
    if (!entry?.architectureView) return;
    restoring = true;
    try {
      restore(entry.architectureView);
    } finally {
      restoring = false;
    }
  }

  window.addEventListener("popstate", event => revisit(event.state));
  for (const eventName of ["click", "change"]) {
    document.addEventListener(eventName, event => {
      if (event.target.closest("button, select, input[type=checkbox]")) save(false);
    });
  }

  return {
    record: () => save(false),
    schedule() {
      if (restoring) return;
      clearTimeout(timer);
      timer = setTimeout(() => save(true), 180);
    },
    reset() { save(true); },
    initialize() {
      if (history.state?.architectureView) revisit(history.state);
      else save(true);
    }
  };
}
