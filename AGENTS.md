# Agents in this project

Software project, run by a lead Claude session that hands tasks to sub-agents (Claude, Codex, agy) in Herdr.

If you were started as a sub-agent with a task id:

- Your brief is `.agents/tasks/<id>.md`. Do only what it asks; stay inside the files it names.
- Write your result to `.agents/results/<id>.md`: what you changed (files), what you checked and how, anything left open. If you are read-only, print it under a `# Result <id>` heading instead.
- Unsure, blocked, or the brief conflicts with the code? Say so in the result and stop; don't guess.
- Don't commit, push, or install new dependencies unless the brief says to.
