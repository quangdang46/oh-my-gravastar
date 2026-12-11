# Archived vendor bundles — provenance

Read-only provenance. Do not edit, implement from, or delete these files;
they are evidence for protocol extraction notes. Moved here (issue #25)
from `docs/research/he-webapp/` with `git mv`, so history follows the
files. The current vendor mirrors stay in `docs/research/`:
`khub-webapp/` (K1-series 916 driver) and `he-webapp/v2/` (HE v2 app) —
those are the live references protocol docs cite.

## he-webapp-v1/

- Source: official GravaStar HE configurator v1 app,
  `https://hub.gravastar.com/gravastar/` (SparkPlayJoy-style `0x5C`
  framing, usage page `0xFFA0`), mirrored during HE macro research;
  see `docs/research/he-macros-research.md`.
- Contents: live v1 build at mirror time (`index-BWI4_t-Z.js` + chunks,
  ~2.5 MB) and `archive-2025-11/`, a Wayback Machine snapshot dated
  2025-11-16 of the same v1 app (~3.7 MB), kept for diffing.
- Why archived: the v1 protocol path is not implemented (the shipped HE
  support is the v2 `[category, command, …]` protocol from
  `docs/research/he-webapp/v2/`); these bundles only serve as diffing /
  provenance evidence, so they no longer sit in the active research tree.
- License note: vendor code, all rights reserved by its owner; mirrored
  in this repository solely as reverse-engineering reference. No code
  from these bundles is copied into the implementation.
