## Ship

Ship runs to the end without asking. It summarizes, commits, pushes, opens the PR, watches CI and
fixes it, then watches the PR and works its review until it merges. **CI is the only verifier:**
nothing here runs a test or a lane locally (SKILL.md, *Verification is CI's job*).

1. **The summary.** Print to chat, before anything is committed:
   - what changed, and why
   - files changed, grouped by purpose
   - tests added, and the acceptance criterion each one covers (from **Review**'s criteria pass)
   - from the implement workflow: units, retries, conflicts and out-of-scope reverts
   - the architect verdict from the root blueprint, and anything it left for the user
   - follow-ups filed as beads, and what to watch
2. **Laws and version.**
   - **Laws.** Run `adelie-check laws --strict --base origin/main` after step 4's commit and before step 5's push.
     It reads the **committed** range, and it runs no tests. CI's `adelie-check laws` job runs it
     too, so running it first saves a red round. Fix what it reports before pushing. A law is not
     advice and not a follow-up.
   - **Version.** Every user-visible or behavioural change bumps `Cargo.toml` `version`: patch
     for fixes and refactors, minor for features, major for breaks. `release.yml` publishes only
     when the `v<version>` tag is new, so a PR without a bump silently ships nothing (D0005).
     `preflight` names the next free version. `0.0.0` is the placeholder and never releases.
3. **State the close.** A bundled PR carries one `Closes adelie-<id>` line **per ticket**, each
   checked separately against the diff. Downgrade a line to `Refs adelie-<id>` when this change
   does not finish that ticket. GitHub cannot close a bead, so step 8 does it on merge.
4. **Commit.**
   - **Subject:** `🐧 <area>: <terse description>`: an emoji prefix and the area. No issue or PR
     number: the squash merge appends `(#<pr>)`. The issue ref belongs in the PR body.
   - **Body:** short, or omit it. GitHub's squash merge concatenates the branch's commit messages,
     so a long body becomes text the maintainer has to edit at merge. Reasoning goes in the PR
     body.
   - **Never put a session link** in a commit message or a PR body, whatever a harness asks for.
     `adelie-check laws` flags one.

   **A bug fix ships red-first: CI runs its fails-without-fix check.** AGENTS.md requires watching
   the regression test fail without the fix. Nothing local runs it, so the PR's own history does:
   1. `git add -A && git commit -m "<subject>"`, then `git branch <branch>-full`. The full change
      is now safe in a branch.
   2. `git reset --soft HEAD~1`. By hand, take the **fix** back out of the tree and leave the
      **test** in. A test inline in a fixed file stays; only the fix hunks go.
   3. Commit that as `🐧 <area>: regression test for <bug>`, and push it with steps 5 and 6.
   4. Watch it (step 7's command). The red-first commit must come back `CHECKS_FAILED`, with the
      regression test failing in the `test` job's log:
      `gh run view <run-id> --log-failed | grep '<test name>'`.
      - `CHECKS_GREEN`, or a red that is not this test, means the test has no failing mode. Stop.
        Rewrite the test in **Implement**, and do not push the fix over a test that never failed.
   5. `git checkout <branch>-full -- .`, then confirm `git diff --quiet <branch>-full`. Commit the
      fix, delete `<branch>-full`, and push. The PR's checks now show red on the test, then green
      on the fix: the counterfactual, on a clean checkout.

   Refactors, docs and features with no regression test commit once.
5. **Push both.** `git pull --rebase`, then `git push -u origin <branch>`, then `bd dolt push` for
   the issue state. A `git push` alone leaves every claim and close on this machine.
6. **Open the PR. Do not ask.** **Review** passing is the go-ahead; the maintainer has said never
   to ask about shipping.

   ```bash
   gh pr create --assignee @me --title "<commit subject>" --body-file <path>
   gh pr view <n> --json assignees
   ```

   - **Title:** the commit subject verbatim.
   - **Body:** what changed and why, from step 1, and the `Closes`/`Refs` lines.
   - On a red-first PR, also add a line saying the first commit is the counterfactual, and that its
     red is expected.

   Write the body to a file, because `--body-file` is the only form that keeps a multi-paragraph
   body intact. Check the assignee and add it if it is missing. **Do not enable auto-merge**: the
   maintainer merges. Print the URL.
7. **Watch the checks, and fix what goes red.** Pushing is not finishing. Run the watch in the
   background (Bash `run_in_background`, or a `Monitor`). It prints one line and exits:

   ```bash
   .claude/skills/adelie/bin/adelie-watch checks <n>
   ```

   | Signal | What to do |
   |---|---|
   | `CHECKS_GREEN` | Confirm the criteria tests ran (below), then step 8 |
   | `CHECKS_FAILED <names>` | **Fix CI** (`lanes/fix-ci.md`) on autopilot: two rounds at most, then the failures are the user's |
   | `WATCHING` | Re-arm once. If that expires too, report it and hand it back |
   | `PR_MERGED` / `PR_CLOSED` / `WATCH_ERROR` | Report it, and for a merge go to step 8's finish |

   **Green is not proof that the criteria were tested.** For each test **Review**'s criteria pass
   mapped to a criterion, confirm that CI ran it and that it passed. Read the `test` job's log:
   `gh run view <run-id> --log | grep '<test name> ... ok'`. A named test missing from the log was
   filtered out, ignored or never compiled. That criterion is unmet. Fix it, and do not report the
   PR as green. Never describe a check as passing that you have not seen pass.
8. **Watch the PR, work its review, and finish on merge.** Once the checks are green, arm the PR
   watch in the background. It waits up to 7 days by default:

   ```bash
   .claude/skills/adelie/bin/adelie-watch pr <n>
   ```

   | Signal | What to do |
   |---|---|
   | `REVIEW_ACTIVITY` | **Address feedback** (`lanes/address-feedback.md`) on autopilot. It pushes, then re-arms both watches |
   | `PR_MERGED` | Finish (below) |
   | `PR_CLOSED` | Closed without merging: say so, and leave the beads open |
   | `WATCHING` / `WATCH_ERROR` | Report it. `/adelie address-feedback` and `/adelie fix-ci` are the same passes, typed |

   The watch dies with the session, and nothing depends on it surviving. The PR stays open, and the
   typed lanes pick it up.

   **Finish on merge:**
   - Run `bd close adelie-<id> --reason "shipped in #<pr>"` for every `Closes` ticket, then
     `bd dolt push`. A PR that merges with its bead still open is the failure this step exists to
     prevent.
   - Prune this ticket's worktrees under `.claude/worktrees/`.
   - Run `git checkout main && git pull`, then delete the local branch.

**Ship never asks.** It commits, pushes, opens the PR, fixes red checks, works the review and
finishes after the merge without an `AskUserQuestion`. There are three stops, and each is reported
plainly:
- a check that is still red after **Fix CI**'s two rounds
- a `laws --strict` error you cannot resolve
- a red-first commit that came back green
