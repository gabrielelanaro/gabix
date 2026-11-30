"use strict";

function createNavigationHistory(capture, restore) {
  const back = document.getElementById("nav-back");
  const forward = document.getElementById("nav-forward");
  const limit = 100;
  let entries = [];
  let index = -1;
  let timer;
  let restoring = false;

  function updateButtons() {
    back.disabled = index <= 0;
    forward.disabled = index >= entries.length - 1;
  }

  function record() {
    clearTimeout(timer);
    timer = undefined;
    if (restoring) return;
    const state = JSON.stringify(capture());
    if (entries[index] === state) return;
    entries.splice(index + 1);
    entries.push(state);
    if (entries.length > limit) entries.shift();
    index = entries.length - 1;
    updateButtons();
  }

  function go(direction) {
    if (timer !== undefined) record();
    const destination = index + direction;
    if (destination < 0 || destination >= entries.length) return;
    restoring = true;
    try {
      restore(JSON.parse(entries[destination]));
      index = destination;
    } finally {
      restoring = false;
      updateButtons();
    }
  }

  back.onclick = () => go(-1);
  forward.onclick = () => go(1);
  document.addEventListener("pointerdown", () => {
    if (timer !== undefined) record();
  }, { capture: true });
  for (const eventName of ["click", "change"]) {
    document.addEventListener(eventName, event => {
      if (event.target.closest("button, select, input[type=checkbox]") &&
          !event.target.closest(".history-controls")) record();
    });
  }

  return {
    schedule() {
      if (restoring) return;
      clearTimeout(timer);
      timer = setTimeout(record, 180);
    },
    reset() {
      entries = [];
      index = -1;
      record();
    }
  };
}
