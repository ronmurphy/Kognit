#!/usr/bin/env bash
# Create a small throwaway workspace for trying Kognit, especially together
# with tools/fake-claude.py (whose scripted edits target these files).
#
#   ./tools/demo-workspace.sh            # creates ./demo-workspace
#   ./tools/demo-workspace.sh /tmp/play  # somewhere else
set -euo pipefail

dir="${1:-demo-workspace}"
mkdir -p "$dir/img"

cat > "$dir/notes.md" <<'MD'
# Kitten intake notes

Three fosters arrived today.

- **Pepper**: ~5 weeks, eating well
- **Mochi**: ~5 weeks, a bit sneezy
- **Biscuit**: ~6 weeks, climbs everything

![pepper](img/pepper.svg)

```rust
fn feed(kittens: &mut [Kitten]) {
    for k in kittens { k.feed(); }
}
```
MD

cat > "$dir/main.rs" <<'RS'
//! Demo file for the editor.
use std::collections::HashMap;

fn main() {
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for w in "the quick brown fox jumps over the lazy dog the end".split(' ') {
        *counts.entry(w).or_insert(0) += 1;
    }
    println!("{counts:?}");
}
RS

cat > "$dir/img/pepper.svg" <<'SVG'
<svg xmlns="http://www.w3.org/2000/svg" width="240" height="160" viewBox="0 0 240 160">
  <rect width="240" height="160" fill="#e6c8a0"/>
  <ellipse cx="120" cy="80" rx="60" ry="50" fill="#5a463c"/>
  <circle cx="100" cy="70" r="6" fill="#f0e68c"/>
  <circle cx="140" cy="70" r="6" fill="#f0e68c"/>
  <text x="120" y="148" font-family="sans-serif" font-size="14" text-anchor="middle" fill="#333">pepper</text>
</svg>
SVG

echo "Demo workspace created at: $dir"
echo "Try:  cargo run -p kognit-app -- $dir/notes.md"
