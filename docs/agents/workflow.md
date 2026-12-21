# Agent implementation workflow

## 1. Take the ticket

The main agent owns one end-to-end ticket at a time. Read its acceptance criteria, parent spec, and blockers. Proceed on routine implementation choices; stop for the user's decision before changing agreed behavior, architecture, or scope.

## 2. Delegate independent slices

The main agent defines shared interfaces and owns integration. Delegate independent slices when practical, with one owner per set of files. Keep tightly coupled work together. Each worker reports changed files, behavior delivered, checks run, and anything unresolved. Workers leave cross-slice verification and commits to the main agent.

## 3. Review every ticket

Get an independent review of both spec compliance and code quality on each implementation ticket. Reviewers cite findings and do not edit. The main agent resolves findings and owns the final integrated change.

## 4. Verify and commit

After the final edit, run the focused checks that cover changed behavior and the ticket's named edge cases. Verify a changed user interface through the actual interface. Record the checks and results, including any platform or environment limits. If a required acceptance check is blocked, report it and leave the ticket incomplete.

The main agent makes a local commit after each verified ticket, containing only that ticket's changes. Push only on separate user request.
