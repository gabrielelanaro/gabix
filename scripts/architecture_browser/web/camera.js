"use strict";

const minimumZoom = 0.14;
const maximumZoom = 2.8;

function createCamera(viewport, world, controls, fit, onCamera = () => {}) {
  const camera = { x: 0, y: 0, scale: 1 };
  let panFrame = 0;
  let panTarget;
  const minimap = createMinimap(viewport, (x, y) => {
    stopPan();
    camera.x = viewport.clientWidth / 2 - x * camera.scale;
    camera.y = viewport.clientHeight / 2 - y * camera.scale;
    updateCamera();
  }, onCamera);
  const toolbarBottom = () => {
    const toolbar = viewport.querySelector(".toolbar").getBoundingClientRect();
    return toolbar.bottom - viewport.getBoundingClientRect().top;
  };

  function updateCamera() {
    world.style.transform = `translate(${camera.x}px, ${camera.y}px) scale(${camera.scale})`;
    const step = Math.max(12, 22 * camera.scale);
    viewport.style.setProperty("--step", step + "px");
    viewport.style.setProperty("--grid-x", camera.x % step + "px");
    viewport.style.setProperty("--grid-y", camera.y % step + "px");
    controls.zoom.value = Math.round(camera.scale * 100) + "%";
    controls.zoomIn.disabled = camera.scale >= maximumZoom;
    controls.zoomOut.disabled = camera.scale <= minimumZoom;
    minimap.paint(camera);
    onCamera();
  }

  function stopPan() {
    cancelAnimationFrame(panFrame);
    panFrame = 0;
    panTarget = undefined;
  }

  function centerOn({ x, y, width, height }, animate = true) {
    stopPan();
    const targetX = viewport.clientWidth / 2 - (x + width / 2) * camera.scale;
    const targetY = viewport.clientHeight / 2 - (y + height / 2) * camera.scale;
    if (!animate || matchMedia("(prefers-reduced-motion: reduce)").matches) {
      camera.x = targetX;
      camera.y = targetY;
      updateCamera();
      return;
    }
    const fromX = camera.x;
    const fromY = camera.y;
    const start = performance.now();
    panTarget = { x: targetX, y: targetY };
    function step(now) {
      const progress = Math.min(1, (now - start) / 300);
      const eased = progress * progress * (3 - 2 * progress);
      camera.x = fromX + (targetX - fromX) * eased;
      camera.y = fromY + (targetY - fromY) * eased;
      updateCamera();
      if (progress < 1) panFrame = requestAnimationFrame(step);
      else stopPan();
    }
    panFrame = requestAnimationFrame(step);
  }

  function zoomAt(next, x, y) {
    stopPan();
    const scale = Math.max(minimumZoom, Math.min(maximumZoom, next));
    const ratio = scale / camera.scale;
    camera.x = x - (x - camera.x) * ratio;
    camera.y = y - (y - camera.y) * ratio;
    camera.scale = scale;
    updateCamera();
  }

  function zoomFromCenter(multiplier) {
    zoomAt(camera.scale * multiplier, viewport.clientWidth / 2, viewport.clientHeight / 2);
  }

  const activePointers = new Map();
  const midpoint = ([a, b]) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
  const distance = ([a, b]) => Math.hypot(a.x - b.x, a.y - b.y);
  const relativePoint = event => {
    const bounds = viewport.getBoundingClientRect();
    return { x: event.clientX - bounds.left, y: event.clientY - bounds.top };
  };

  viewport.addEventListener("pointerdown", event => {
    if (event.button > 1 || event.target.closest(".toolbar") ||
        event.button === 0 && event.target.closest("button") && !activePointers.size) return;
    stopPan();
    event.preventDefault();
    viewport.focus({ preventScroll: true });
    viewport.setPointerCapture(event.pointerId);
    activePointers.set(event.pointerId, relativePoint(event));
    viewport.classList.add("dragging");
  });
  viewport.addEventListener("pointermove", event => {
    if (!activePointers.has(event.pointerId)) return;
    const before = [...activePointers.values()].slice(0, 2);
    activePointers.set(event.pointerId, relativePoint(event));
    const after = [...activePointers.values()].slice(0, 2);
    const from = before.length === 1 ? before[0] : midpoint(before);
    const to = after.length === 1 ? after[0] : midpoint(after);
    camera.x += to.x - from.x;
    camera.y += to.y - from.y;
    if (after.length === 2 && distance(before) > 0) {
      zoomAt(camera.scale * distance(after) / distance(before), to.x, to.y);
    } else {
      updateCamera();
    }
  });
  for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
    viewport.addEventListener(type, event => {
      const ended = activePointers.delete(event.pointerId);
      viewport.classList.toggle("dragging", activePointers.size > 0);
      if (ended && !activePointers.size) onCamera();
    });
  }
  viewport.addEventListener("wheel", event => {
    if (event.target.closest(".toolbar")) return;
    stopPan();
    event.preventDefault();
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? viewport.clientHeight : 1;
    if (event.ctrlKey || event.metaKey) {
      const point = relativePoint(event);
      zoomAt(camera.scale * Math.exp(-event.deltaY * unit * .003), point.x, point.y);
    } else {
      camera.x -= (event.shiftKey && !event.deltaX ? event.deltaY : event.deltaX) * unit;
      camera.y -= (event.shiftKey && !event.deltaX ? 0 : event.deltaY) * unit;
      updateCamera();
    }
  }, { passive: false });

  viewport.addEventListener("keydown", event => {
    if (event.target !== viewport) return;
    const move = { ArrowLeft: [80, 0], ArrowRight: [-80, 0], ArrowUp: [0, 80], ArrowDown: [0, -80] }[event.key];
    if (move) {
      stopPan();
      camera.x += move[0];
      camera.y += move[1];
      updateCamera();
    } else if (event.key === "+" || event.key === "=") zoomFromCenter(1.25);
    else if (event.key === "-") zoomFromCenter(0.8);
    else if (event.key === "Home") fit();
    else return;
    event.preventDefault();
  });
  controls.zoomIn.onclick = () => zoomFromCenter(1.25);
  controls.zoomOut.onclick = () => zoomFromCenter(0.8);
  controls.fit.onclick = () => fit();
  viewport.addEventListener("focusin", event => {
    if (panFrame || !world.contains(event.target) || !event.target.matches("button:focus-visible")) return;
    const bounds = viewport.getBoundingClientRect();
    const node = event.target.getBoundingClientRect();
    if (node.top >= bounds.top + toolbarBottom() + 8 && node.bottom <= bounds.bottom - 12 &&
        node.left >= bounds.left + 12 && node.right <= bounds.right - 12) return;
    camera.x += (bounds.left + bounds.right - node.left - node.right) / 2;
    camera.y += (bounds.top + bounds.bottom - node.top - node.bottom) / 2;
    updateCamera();
  });

  function fitBounds({ x = 0, y = 0, width, height }, scaleFloor = minimumZoom) {
    stopPan();
    const margin = viewport.clientWidth < 560 ? 22 : 44;
    const availableWidth = Math.max(1, viewport.clientWidth - 2 * margin);
    const top = toolbarBottom() + 9;
    const availableHeight = Math.max(1, viewport.clientHeight - top - 54);
    camera.scale = Math.max(scaleFloor, Math.min(1.12, availableWidth / width, availableHeight / height));
    camera.x = (viewport.clientWidth - width * camera.scale) / 2 - x * camera.scale;
    camera.y = top + Math.max(0, (availableHeight - height * camera.scale) / 2) - y * camera.scale;
    updateCamera();
  }

  function snapshot() {
    const { x, y } = panTarget || camera;
    return { x: Math.round(x * 100) / 100, y: Math.round(y * 100) / 100, scale: camera.scale };
  }

  function restore(state) {
    stopPan();
    Object.assign(camera, state);
    updateCamera();
  }

  return Object.assign(camera, {
    update: updateCamera, fitBounds, centerOn, stopPan, snapshot, restore, setScene: minimap.setScene
  });
}
