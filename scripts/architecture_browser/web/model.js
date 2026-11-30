"use strict";

const sides = ["before", "after"];
const svgNS = "http://www.w3.org/2000/svg";

const parseSymbolPath = path => path.match(/^(.*)\/@[^/]+\/(.+)$/);
const displayPath = path => {
  const symbol = parseSymbolPath(path);
  return symbol ? symbol[1] + " · " + symbol[2] : path;
};

function fuzzyScore(term, text) {
  if (text === term) return 120;
  const offset = text.indexOf(term);
  if (offset === 0) return 100;
  if (offset > 0) return 80 - Math.min(12, offset);
  let cursor = 0;
  let boundaryHits = 0;
  let first = -1;
  for (const letter of term) {
    const match = text.indexOf(letter, cursor);
    if (match === -1) return -Infinity;
    if (first === -1) first = match;
    if (match === 0 || /[^a-z0-9]/.test(text[match - 1])) boundaryHits++;
    cursor = match + 1;
  }
  return 46 + Math.min(12, boundaryHits * 4) - Math.min(23, cursor - first - term.length);
}

function changeKind(change) {
  if (change.operation === "make-private") return "Made private";
  if (!change.before) return "Added";
  if (!change.after) return "Removed";
  if (Array.isArray(change.after)) return "Split";
  return change.before === change.after ? "Edited" : "Moved";
}

const changeStyle = change => changeKind(change).toLowerCase().replaceAll(" ", "-");

function changePaths(change, snapshot) {
  const path = change?.[snapshot];
  return Array.isArray(path) ? path : path ? [path] : [];
}
