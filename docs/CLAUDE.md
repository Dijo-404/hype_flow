# Hype Flow rules

- Write no comments. The only exceptions are licence notices, `SAFETY:` notes on `unsafe`, and one line for a quirk the code cannot show. `make check` fails above the limit in `tools/check-comments.sh`; never raise it.
- Leave no dead code, unused files, unused dependencies, or background work nobody needs. Delete what a change orphans in the same change.
