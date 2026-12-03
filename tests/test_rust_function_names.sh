#!/bin/sh
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
python="$root/target/lint-venv/bin/python"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
git init -q
mkdir -p scripts/lint
lint=scripts/lint/lint-rust-function-names.py
cp "$root/$lint" "$lint"
cat > allowed.rs <<'RS'
struct Slot(u32);
impl TryFrom<u32> for Slot {
    type Error = ();
    fn try_from(value: u32) -> Result<Self, ()> { Ok(Slot(value)) }
}
fn poll(lock: &std::sync::Mutex<()>) { drop(lock.try_lock()); }
extern "C" { fn try_external(); }
RS
"$python" "$lint"
cat > rejected.rs <<'RS'
fn r#try_free() {}
impl Slot { fn try_method(&self) {} }
trait Read { fn try_read(&self); }
trait DefaultRead { fn try_read_default(&self) {} }
impl Read for Slot { fn try_read(&self) { fn try_nested() {} } }
RS
status=0
"$python" "$lint" > report || status=$?
[ "$status" -eq 1 ]
for item in '1: try_free' '2: try_method' '3: try_read' '4: try_read_default' '5: try_nested'; do
    grep -F "rejected.rs:$item:" report >/dev/null
done
grep -Fx '5 Rust function naming findings' report >/dev/null
printf '%s\n' '[rust-function-names] PASS'
