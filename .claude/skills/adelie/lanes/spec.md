## Spec

1. Run the research workflow. It fans out four fixed lenses (modules, tests, laws, prior art)
   and returns a proposed directory partition plus the scope forks it could not settle:
   `Workflow({ scriptPath: ".claude/skills/adelie/spec.workflow.js", args: { id, ask } })`
   Ask something before you launch it only if the ambiguity would send the *research* somewhere
   useless — the ticket names no surface at all, or two readings of it share no files.
   Otherwise research first: a question asked from the code is a better question than the same
   question asked from the title.
2. **Falsify the criteria you inherited, before the gate.** Take each acceptance criterion the
   ticket already states and ask what would have to be true for it to fail. A criterion that
   holds with and without the fix is not a weaker check, it is no check, and it is the one
   defect the rest of this pipeline cannot catch: it propagates into the blueprint, then into
   an implementation agent, then into the criteria pass that grades the work against it. The
   research above is what makes this answerable — nidus-g4h's (found in nidus) "assert the reopened store
   returns the upserted rows through a filtered query" reads fine on the ticket and is
   unfalsifiable in the code, and only tracing every reader of the flag showed it. When one has
   no failing mode, carry it into the scope gate as a question with the criterion you would
   ship instead, and fix the ticket (`bd update <id> --description`) once the user agrees.
3. **The scope gate — ask before you write, not after.** `partition.scope_questions` is the
   seed. Drop any the ticket already answers, add anything the research surfaced that the
   partition missed, and put what is left in **one** `AskUserQuestion` (four maximum), each
   with concrete options and what each one adds to or drops from the change. Lead with the 2–3
   sentence understanding summary, so the answers land against your reading rather than theirs.

   The rule is positional, not advisory: **no `BLUEPRINT-*.md` exists on disk until these are
   answered.** Once a blueprint is written the question silently changes from "what should this
   be" to "is this wrong" — a worse question, asked later, against work already done. And a
   scope assumption is not local: it is baked into every sub-blueprint, so walking one back
   means rewriting all of them. If `scope_questions` comes back empty and you agree the ask is
   unambiguous, say so in one line and go to step 4 — an invented question is its own noise.
4. **You** write the blueprints from the research and the answers — do not delegate this. The
   gate the user approves must be yours.

   **Several tickets are ONE blueprint set and ONE PR, never one per ticket.** When the target
   names more than one issue, they share a branch, a root blueprint and a PR
   whose body carries a `Closes` line each. Splitting them is the expensive default: N review cycles over one tree, and N chances to leave a bead open. `<id>` is then the tickets
   joined by `-` (`BLUEPRINT-adelie-hzi-61d.md`). One root blueprint covers all of them: one
   summary, one file list, one lane set, and a per-ticket section for its own root cause,
   acceptance criteria and tests. Split into separate PRs only when the user asks, or when one
   ticket is blocked and the rest should not wait for it — say which and why.

   A ticket that turns out to need **no code** still gets its section, recording what was
   measured and why it closes; it just contributes no files.
   - `BLUEPRINT-<id>.md` in **each directory** that will change.
   - `BLUEPRINT-<id>.md` at the **repo root**: summary, the table of sub-blueprints, complete
     file create/modify/remove list, group ordering and why, and the CI jobs that will cover
     it, from `adelie-check lanes` — a coverage map for the reader, not commands to run.
   - Never name these `SPEC-*.md` — `SPEC.md` at the root is adelie's product spec.
   - Each sub-blueprint carries: context, files to modify/create/remove, concrete code
     patterns to mirror (path + line range + snippet, so the agent never re-explores), the
     test pattern for that area, acceptance criteria, the CI jobs that cover it, and a scope
     boundary naming the files it may NOT touch.
5. **The architect review.** The `overbearing-architect` agent (`.claude/agents/`) reviews the
   blueprints, and you revise them, before the user reads them. That way the gate shows a plan
   that has already been challenged on its design, not one with the challenge attached.

   **Run it when the plan changes adelie's shape.** Any one of these counts:
   - a new or changed on-disk record, manifest field, file kind, or anything GC must learn about
   - a new statement, a `pub` API item, a surface command, an MCP tool, or a new flag
   - a new module, trait, engine, background thread or lock
   - a new dependency, or a change to a feature gate
   - something that contradicts or supersedes a `D####`
   - a change that touches more than one layer (`storage`/`exec`/`sql`/surfaces)

   **Skip it** when none of those hold. That is usually a bug fix inside the existing shape, or
   a docs or tooling change. Decide from the blueprints' file lists, not the ticket's type: a
   "bug" that adds a manifest field gets the review.

   **Brief it with the plan, not your opinion of it.** Make one foreground `Agent` call with
   `subagent_type: overbearing-architect`. Give it the ticket id, the root blueprint and every
   sub-blueprint by path, and the scope-gate questions with the user's answers. A decision the
   user made counts as a stated reason, so the architect argues with it only if it breaks a
   commitment. Ask for a plan review in its standard output.

   **Revise.** Handle every finding, blocking and nit:
   1. **Agree:** change the blueprints.
   2. **Disagree:** keep the blueprint and write down why. A reason is code, a requirement or a
      `D####`, not a preference.
   3. **It would overturn a scope-gate answer:** do not change the blueprint. Carry the finding
      into the plan gate as a decision for the user.

   Record the outcome in the root blueprint under `## Architect review`: the verdict, then one
   line per finding (`F1 applied: …`, `F2 declined: …`, `F3 for the user: …`). A skipped review
   gets the section too, with the reason, so a reviewer can check the skip.

   The review is one pass. The architect does not re-review the revision; the user does that at
   the gate.
6. **The plan gate.** One `AskUserQuestion`: what you are about to build in 2–3 sentences, the
   unit list, the file create/modify/remove count, and the architect's verdict with every
   finding still left for the user. Options: approve / refine (they edit,
   then re-ask) / reject (delete the blueprints, stop). Scope was settled at step 3 — do not
   re-ask it here. Carry a decision into this gate only if writing the blueprints or the
   architect review surfaced a fork the research did not; small reversible details belong in the
   blueprint's open questions instead.

**Do not implement anything until the user picks approve.**

