## Fix CI

Make the branch's PR green. The PR is the one for the current branch, or the number in the
target.

**Two ways in.** Typed by hand (`/adelie fix-ci`), it runs the whole lane and reports. Reached from
**Ship** or **Address feedback** on a `CHECKS_FAILED` line, it is on **autopilot**. Steps 1 and 2
start from the checks that line named, and step 5 commits, pushes and re-arms the watch without
offering. It gets **two rounds**. If the checks are still red after the second, stop and hand the
failures to the user rather than grinding.

**Reproduce the failing test, not the lane.** Read the failure from CI's log, then run the failing
test by name (`cargo test [--features <f>] <filter>`), with the features of the step that failed.
Never re-run the whole job locally (SKILL.md, *Scoped tests are yours*). A fix you could not
reproduce is a guess, so label it as one when you report it.

1. **Find the PR and read the checks.**
   ```bash
   gh pr view --json number,url,headRefName
   gh pr view --json statusCheckRollup
   ```
   No PR for this branch → stop and say so. Every check passing → stop and say so.
   Otherwise show a table of every check with its name, conclusion and URL.
2. **Get the actual failure.** Take the run id from the check's URL, then:
   ```bash
   gh run view <run-id> --json jobs     # which jobs and steps failed
   gh run view <run-id> --log-failed    # the failure output
   ```
   The jobs are in `.github/workflows/ci.yml`:
   - `fmt`
   - `build-budget` (D0004)
   - `clippy` (lean, then default build)
   - `test` (lean, then default build)
   - `release`
   - `Miri`
   - `bench` (the DuckDB differential and the bench smoke)
   - `adelie-check selftest`
   - `adelie-check laws`

   Say what failed and why, with the error text, and which step: lean or default build, unit or
   e2e. The step usually says where the fix belongs, because the default build is the only one
   that compiles `src/cli`, `src/mcp` and `src/server`.
3. **Work out which side is wrong: the code or the test.** Read the failing test and the code it
   exercises, then `git diff origin/main...HEAD` to see what this PR changed.
   - The PR changed intended behaviour → update the test.
   - The PR broke something → fix the code.
   - Never update a test to match code you have not read, and never "fix" a test that is correctly
     reporting a bug. That turns a red build into a shipped defect.
   - An infrastructure failure is neither: a flake, a runner problem, a cache, or an upstream
     crate. Say so and stop rather than changing code to work around the pipeline. On autopilot it
     does not count as a round. You may re-run the job once (`gh run rerun <run-id> --failed`) and
     re-arm the watch.
   - A first-ever run of a job is the likeliest place for a latent problem to surface rather than a
     new one. Weigh that before blaming the diff.
4. **Fix it, and re-run the failing test by name.** Follow AGENTS.md. For a formatting failure,
   run `cargo fmt`; for a laws failure, `adelie-check laws`. A Miri or build-budget failure has no
   scoped reproduction: fix it from the log, and let the push test it.
5. **Report, commit and push.** Report what failed, why, and what you changed.

   **On autopilot**, or when **Address feedback** is holding uncommitted work: do not offer. Commit
   under **Ship** step 4's rules, push, and re-arm the checks watch in the background:
   ```bash
   .claude/skills/adelie/bin/adelie-watch checks <n>
   ```
   - `CHECKS_GREEN` ends the lane.
   - `CHECKS_FAILED` starts round two. There is no round three: report what is still red and
     stop.
   - `WATCHING`: re-arm once, then report and stop.

   **Typed by hand with nothing else in flight:** commit and push the same way, then watch the
   checks just as autopilot does. Never push from `main`.
