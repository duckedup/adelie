## Implement

Needs blueprints. If none exist for this target, run **Spec** first (including its gate).

1. `mktemp -d` for patches and agent logs.
2. Read every sub-blueprint. For each, compute its lanes:
   `adelie-check lanes --paths <that dir's files> --json`.
3. Fan out:
   `Workflow({ scriptPath: ".claude/skills/adelie/implement.workflow.js",
               args: { id, scratchDir, groups } })`
   Each unit is `{ dir, content, path }`. **Pass `path` — the absolute path to that
   sub-blueprint** — as well as `content`. `content` is captured for *every* group the moment
   you launch, so without `path` a blueprint edited mid-run reaches nobody, including groups
   that have not started; the agent reads `path` at its own start instead. The file is
   gitignored, so it is never in the agent's worktree and the path must be absolute (#175).
   **A worktree is cut from the default branch, not from your branch.** If the branch already
   carries commits (an earlier run, a hand fix), write them to a patch
   (`git diff origin/main HEAD --binary > <scratch>/base.patch`) and pass it as `basePatch`, or
   every agent builds against a tree missing that code. Found in adelie-v5u: a group-2 agent
   wrote against `main` and returned stubs-as-new-files that would not apply.
   **Groups sequence state, not just timing.** A later group is handed every earlier patch and
   applies them before it starts, because that dependency is the only reason it is a later
   group. So put a blueprint in group N+1 exactly when it needs group N's code to exist —
   "implement the thing" then "test the thing" is the usual split.
   Each agent is sonnet, runs in its own worktree, and returns a patch. They do **not** build
   or run lanes — see "Workers do not build" under Fleet; CI verifies once, on the pushed tree.
   Tell the user to watch with `/workflows`.
4. **You merge — this is not delegated.** For each returned patch:
   `git apply --whitespace=nowarn <patch_file>`. On conflict, resolve it yourself or re-run
   that one unit; never abandon a patch silently.
5. **A bug fix owes a fails-without-fix check, and CI runs it.** AGENTS.md requires the
   regression test to be seen failing without the fix. Nothing in this pipeline proves that by
   accident: workers do not build, and later groups start from earlier patches. So it is proved
   on purpose, by CI. **Ship** step 4 pushes the test without the fix first and watches it go
   red, then pushes the fix. What you owe here is a change where that is possible: the
   regression test asserts the bug's symptom, and the fix hunks can be removed while the test
   stays. Do not run the test locally. An unverified regression test claimed as verified is
   worse than none, and the red-first commit is the verification.
6. **Check scope before you trust the merge.** A patch is cut with `git add -A`, so it carries
   everything in that worktree, not just the blueprint's directory. The workflow returns
   `out_of_scope` per patch, but it is derived from the agent's own `files_changed` — confirm
   it against the patch itself (`git apply --numstat <patch_file>`) rather than believing it,
   and revert what does not belong.

   **Do not run tests, lanes or builds here. CI runs them.** `adelie-check lanes` tells you which
   CI jobs cover the files you touched. It is a coverage map, not a script. What the main thread
   owes instead is a tree worth pushing: the patches merged, scope confirmed, nothing half-applied.
   **Ship** pushes it and watches the checks.

   The reason is not only wall clock. A local run proves something about *your* machine and
   *your* feature flags, and this pipeline writes to the tree constantly: applying the next
   group's patch, formatting. A run overlapping any of that is evidence about a tree nobody has,
   and a hang or a red result costs a detour into a machine-local artefact. CI runs a clean
   checkout, every job, once.
7. Report failures from the workflow with their blockers and log paths, and ask whether to
   investigate, skip, or abort. A worker that could not finish is a different thing from a
   red lane, and it is the only failure you can see before CI.
8. On success delete the blueprint files, then continue to **Review**.

