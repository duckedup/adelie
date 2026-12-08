## Address feedback

Work the PR's unresolved review threads and review summaries. The PR is the one for the current
branch, or the number in the target.

**Two ways in, and they differ in one step.** Typed by hand (`/adelie address-feedback`), it confirms
its categories before it acts. Woken by **Ship**'s PR watch (a `REVIEW_ACTIVITY` line), it is on
**autopilot** and runs start to finish without asking. The user opted into the whole ship when they
asked for the ticket, and a question minutes later is the manual step the watch exists to remove.
Only step 4 changes; every other rule holds either way.

Autopilot is not silence. Everything the confirm step would have shown is still printed, and
anything that needs the user is named in step 7. It just does not block.

**This lane changes code and resolves threads. It does not talk to reviewers.** Reactions and
resolution are its whole vocabulary (SKILL.md, *The user's voice is theirs*). A thread that needs
words is reported to the user in chat. A reply is posted only as text the user approved when asked.

1. **Fetch the threads.**
   ```bash
   NAMEOWNER=$(gh repo view --json nameWithOwner --jq .nameWithOwner)
   gh api graphql -F owner="${NAMEOWNER%%/*}" -F repo="${NAMEOWNER##*/}" \
     -F number="$(gh pr view --json number --jq .number)" -f query='
     query($owner:String!,$repo:String!,$number:Int!){
       repository(owner:$owner,name:$repo){ pullRequest(number:$number){
         reviewThreads(first:100){ nodes{ id isResolved
           comments(first:1){ nodes{ databaseId body path line author{login} } } } }
         reviews(last:20){ nodes{ id databaseId state body author{login} } } } } }'
   ```
   No PR for this branch → stop and say so. A review whose `body` is non-empty is a summary
   comment. Split it into one item per point it makes. Do not fetch the PR's other top-level
   comments: they are rarely actionable, and they cost context.
2. **Filter.**
   - Drop threads with `isResolved: true`.
   - On a re-run, drop comments this lane already reacted to:
     `gh api repos/$NAMEOWNER/pulls/comments/<databaseId>/reactions --jq '[.[].content]'`.

   Keep the thread `id` for resolving and the comment `databaseId` for reactions. They are
   different identifiers, and both are needed.

   Nothing left? Say so. On autopilot that is not the end: go to step 8, because the checks may
   still be red.
3. **Categorize, without reading files yet.** The comment's `body`, `path` and `line` are enough
   to sort by:
   - **Valid:** a real bug, a meaningful improvement, or a law or AGENTS.md rule broken.
   - **Discussion needed:** has merit, but the direction is the user's call.
   - **No action needed:** outdated, already handled, or not applicable.

   Show a table with these columns: #, author, file:line, the comment cut to about 80 characters,
   category. Below it, justify every *No action* and *Discussion* row. A dismissal without a reason
   is not a dismissal.
4. **Confirm, unless this is autopilot.**
   - **Typed by hand:** one `AskUserQuestion`. The user may redirect the discussion items or
     overrule a category.
   - **On autopilot:** do not ask. Print the table and carry on, with two changes:
     - A **Discussion** row is not dismissed and not guessed at. Leave the thread open, take no
       action on it, and name it in step 7.
     - A **No action** row still gets its 👎 and its resolution in step 5. The reaction is the
       record, and the user can reopen the thread.

   A comment that is ambiguous about what the *code* should do is a Discussion row. Autopilot
   changes who is asked, never whether a guess gets written into the code.
5. **Dismiss what needs no action.** For every *No action* thread, and every *Discussion* the user
   chose to drop, batch these in parallel:
   ```bash
   gh api repos/$NAMEOWNER/pulls/comments/<databaseId>/reactions -f content=-1
   gh api graphql -f query='mutation($id:ID!){resolveReviewThread(input:{threadId:$id}){thread{id}}}' -f id=<thread id>
   ```
6. **Address the rest.** For each valid item:
   1. *Now* read the code around its `line`: about 50 lines, not the whole file.
   2. Make the change.
   3. Resolve the thread. Resolution is the acknowledgement; no 👍.

   A comment you disagree with is not settled by resolving it. Leave it open and tell the user in
   chat: the thread, the reviewer, and what you disagree with. Do not argue in the thread.

   A summary review has no thread to resolve. Work its items the same way. Once every one is
   addressed or dismissed, react to the review once with 👍, so the next pass skips it. An item
   left for the user leaves the review unreacted.

   A change that alters behaviour owes its test, as in **Implement**. A bug a reviewer found owes
   the fails-without-fix check in **Implement** step 5. Run the tests you touched by name.
7. **Report.** What changed and why, per item. Name every thread left open and why it is the
   user's to answer. That list is the handoff, and the only place a disagreement gets voiced.
8. **Checks, commit and push.** Feedback fixes and a CI fix ride in one push.
   - Checks red → run **Fix CI** steps 1–4 now, on this branch, before committing.
   - Anything changed → commit under **Ship** step 4's rules, then `git pull --rebase` and
     `git push`. Then run `bd dolt push` if any bead changed. Then re-arm both watches in the
     background:
     ```bash
     .claude/skills/adelie/bin/adelie-watch checks <n>
     .claude/skills/adelie/bin/adelie-watch pr <n>
     ```
     Handle `CHECKS_*` as **Fix CI** step 5 does, and handle the PR watch's line as **Ship**
     step 8 does.
   - Nothing changed and the checks are green → say so, re-arm the PR watch, and stop.

   Never push from `main`.
