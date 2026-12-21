# Issue tracker: Local Markdown

Issues and specs for this repo live as Markdown files in `.scratch/`.

## Conventions

- One feature per directory: `.scratch/<feature-slug>/`.
- The spec lives at `.scratch/<feature-slug>/spec.md`.
- Each implementation ticket lives at `.scratch/<feature-slug>/issues/<NN>-<slug>.md`, numbered from `01`.
- Record triage state in a `Status:` line near the top of each implementation ticket. See [Triage labels](triage-labels.md) for the status strings.
- Append comments and conversation history under `## Comments` at the bottom of the file.

## Publish and fetch

- **Publish**: write the spec or ticket to its path above, creating directories as needed.
- **Fetch**: read the referenced file. If given a ticket number, look it up in the relevant feature directory; ask for the feature if the number is ambiguous.

## Wayfinding operations

- **Map**: `.scratch/<effort>/map.md` holds Notes, Decisions-so-far, and Fog.
- **Child ticket**: `.scratch/<effort>/issues/<NN>-<slug>.md`, numbered from `01`, with the question in the body. Use `Type:` for `research`, `prototype`, `grilling`, or `task`, and `Status:` for `claimed` or `resolved`.
- **Blocking**: list dependencies near the top as `Blocked by: NN, NN`. A ticket is unblocked once all listed tickets are `resolved`.
- **Frontier**: take the lowest-numbered open, unblocked, unclaimed ticket in the effort's `issues/` directory.
- **Claim**: set `Status: claimed` and save before starting work.
- **Resolve**: append the result under `## Answer`, set `Status: resolved`, and add a short summary and link to Decisions-so-far in `map.md`.
