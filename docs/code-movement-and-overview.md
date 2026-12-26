# Code movement and Overview

What Graphite shows beyond a line diff, how it finds it, and the research
the ideas come from.

| Question | Where |
| --- | --- |
| Which lines changed? | **Diff** |
| Where did this code go, and was it edited on the way? | **Code movement** |
| Who may notice this change? | **Review → Overview** |

## Code movement

There is one list of moves and refactorings, and one place to compare them.
Changes, History, Review, Compare, Stashes and Search all lead to it.

- **Moves** come from `git diff --color-moved`, in any language.
- **Refactorings** come from parsing both versions: a function renamed,
  replaced, extracted, inlined, pulled up or pushed down, a changed
  signature, a renamed local variable. One that git also sees as a move is
  that move with a label, never a second entry.

A label beside an entry says what kind it is. **Filters → Hide refactorings**
leaves the moves alone. In any diff, a **⇄** in the gutter marks a line that
belongs to a refactoring. Click it to compare the two versions.

In a merge, **Refactorings** above the conflicted file lists those between
Incoming and Current. Picking one scrolls both sides to it. It never
resolves a conflict or changes the Result.

Refactorings follow Rodrigo Brito and Marco Tulio Valente's
[RAID: Tool Support for Refactoring-Aware Code Reviews](https://arxiv.org/abs/2103.11453).
Everything runs locally with Git and the project's Tree-sitter grammars. It
uses no upstream RAID code, RefDiff binaries, browser extension, hosted
service or CI job.

### Limits

[The search](../src/diff/refactorings.rs) reads the displayed text, staged
content and unsaved edits included. Marks disappear while you edit until the
new text has been analyzed.

It knows common functions and methods in Rust, C, Go, Java, JavaScript,
TypeScript, TSX and Python. Coverage varies by grammar. Pull up and push down
need simple explicit class inheritance.

It allows 2 MiB per file, 32 MiB of source per comparison and 250,000
definitions, calls and identifier accesses. Invalid syntax, decoding problems
or these limits can skip a file. The diff and git's moves are always there.
Refactorings are suggestions: check them against the source, and don't take
a missing mark as proof that nothing was refactored.

### How refactorings are paired

[The pairing pass](../src/review/overview/refactor.rs) uses these rules.

- A unique match on the body across changed files suggests a function move
  or rename. Graphite checks the surrounding declaration and line bytes
  with only the declared function name removed. Duplicate bodies are
  ambiguous. A matching signature alone is insufficient.
- For a local or parameter rename, Graphite checks a single declaration
  and consistent identifier replacements within the same function. Other
  bytes, including comments and literals, must match. This catches simple
  cases and can miss destructuring, shadowing and macros.
- If a surviving caller replaces a single removed function with a new one,
  Graphite can suggest a replacement even with edits. A unique signature
  match after masking the name plus similar bodies can also suggest a pair.
- A transferred fragment plus a new call suggests extraction. A disappearing
  call and a transfer back into the caller suggest inlining. Always check
  the original fragment, call site and surrounding control flow.

## Overview

**Review → Overview** compares the branch head with its merge base. It lists
the changed functions, and for the picked one shows who uses it. Moves that
change nothing are in Code movement, and every changed file is in Diff.

1. Pick a function. **Group by** File keeps the order of the Diff tab.
   Calls puts functions that use one another together.
2. **Who uses it** shows callers, readers and tests that may notice the
   change. **What it uses** goes the other way. **Before** and **After**
   pick the version where both exist.
3. Click a function in the graph, or step through them with the arrows, to
   see it below in the same diff view as the other tabs, notes included. A
   function the branch doesn't change shows its file as it is. **Start from here** follows the links from that one and
   **Back** returns. Any location opens in Diff.
4. **Look in the whole repository** also searches the files the branch
   doesn't change, up to 3,000 files, 64 MiB or 500,000 definitions, calls
   and identifier accesses.
5. **Before and after** opens the function's refactoring in Code movement.

[The graph](../src/review/overview/graph.rs) keeps the merge base and head
separate. Each function appears once, on its shortest path, so a cycle
cannot repeat forever. The list of direct links includes the other paths.
The canvas shows up to 120 functions. Stepping visits all of them.

[The analysis](../src/review/overview.rs) assigns changed lines to a move,
a definition or a fallback range. Binary files and file renames remain
visible. The worker parses supported snapshots on both sides and reuses
results for the same blob and language. Other languages retain text and
Git move detection. Files over 2 MiB skip the structural pass. A place the
grammar can't read, such as a C macro used like a statement, costs only what
is in it: the file's other functions are still listed. A function with such
a place inside is never taken for merely renamed or moved.

[The visitor](../src/review/symbols.rs) identifies signatures, calls, test
markers and simple shared values such as a C global or Rust static.
Graphite connects changed items through direct calls, shared reads and
writes, and refactoring links. Isolated items are listed by change kind.
A multi-purpose function can still tie separate tasks together.

In Rust and C, a call on a value, such as `x.map()`, is linked only to
methods. Names must be unique within the scanned language and revision. Enabling
the wider scan can remove an apparent edge by revealing another definition.
Scope, overloads, aliases, indirect calls, macros and dynamic dispatch can
produce incorrect or missing links. The shared-value pass recognizes simple
identifier reads and assignments. It does not track arbitrary value flow
through pointers, fields, aliases or function arguments. Verify impact
with the compiler, tests or a trace.

### Check a prediction

Open **Check my understanding** under a function. If the graph has a direct
caller, enter one qualified caller name for the indicated revision. Predict
a concrete input and outcome, then choose **Check**.
The name check accepts any direct caller found in that snapshot and shows
an example. The behavioral prediction is for the reviewer to check against
source and recorded cases. **Ask AI to challenge it** sends the
prediction and source evidence to the configured assistant only on request.
Predictions are temporary and do not gate merging.

### Explain a change

Configure an assistant under **Settings → AI Review**, then click
**Explain this change**. The assistant receives the review context, including
file names and notes, plus up to twelve numbered locations and bounded
source excerpts. It can read the repository using the configured command.
Check that command and its data handling before using it on private code.
Graphite itself needs no model to find any of this.

Click a returned reference such as `[E1]` below the answer to inspect the
supplied location. The reference shows what the model cited. It cannot
establish that the conclusion is correct. Remarks
about a line are added to the diff as inline comments right away, listed under
the answer. **Make it a task** is offered on those the model would fix first:
only you create tasks, so only you can block a merge. Unmatched paths and
invalid lines cannot become notes, and stay in the chat.
Changing the comparison clears the current chat, pending suggestions,
Overview and imported test runs. Saved notes stay with their branch.

### Compare test runs

Select **Overview → Test runs → Copy a template**, fill in both reports and paste
the JSON into the input. Click **Compare**. Graphite runs no
checkout or test commands for this feature. Only import results you trust.

```json
[
  {
    "revision": "<full merge-base object ID>",
    "harness": "integration-v1",
    "environment": "linux-x64",
    "cases": [
      {"test": "test_timeout", "input": "delay=75ms", "run": "ci-107", "status": "pass", "output": "accepted"}
    ]
  },
  {
    "revision": "<full head object ID>",
    "harness": "integration-v1",
    "environment": "linux-x64",
    "cases": [
      {"test": "test_timeout", "input": "delay=75ms", "run": "ci-108", "status": "fail", "output": "timeout"}
    ]
  }
]
```

[The importer](../src/review/behavior.rs) accepts up to 1 MiB. Both reports
must use the same nonempty harness and environment. Each test and input pair
must be unique within its report. Use a nonempty run identifier and status,
and set `"flaky": true` for inconclusive cases. Graphite compares status
and output as strings, and flags missing observations separately. A matching
test name is only a hint. Results describe the supplied cases, with no claim
about untested inputs or the authenticity of the reports.

#### Collect runtime values

The desktop app only reads reports. The separate [Python collector](../scripts/review_trace.py)
**compiles and runs both revisions with your permissions**. Use trusted code
in an isolated environment. Temporary directories keep build products out
of the checkout but provide no sandbox. Use small, bounded programs.

For example, suppose a standalone program in `examples/price.rs` computes
an integer named `total` on line 12 at the merge base and line 15 on the
branch. Run the following from the repository root with Python 3 and
`rustc` available, substituting the actual file, variable and line numbers.

```sh
python3 scripts/review_trace.py --run-trusted --target develop --head HEAD \
  --source examples/price.rs --probe total:12:15 --input 0 --input 7
```

Paste the output into **Test runs**. The script reads committed blobs from
Git, inserts probes in temporary copies, builds each revision and runs each
input as a line on stdin. Each probe must follow a complete statement in a
braced block where the variable is in scope. Use initialized, plain integer
values representable as signed 64-bit numbers. Avoid volatile reads, macros,
control statements and expressions with side effects. Probes can perturb
timing, line numbers and behavior. A zero exit code counts as a pass.

The helper supports a single UTF-8 file at the same path on both sides,
using Rust 2024 or C11 with `cc`. It allows 60 seconds per build and 10
seconds per case. Repeat `--probe` for distinct names and `--input` for
different cases. For Cargo workspaces or multi-file builds, supply reports
from your own test harness. A case may include this optional field.

```json
{"probes": [{"path": "examples/price.rs", "line": 12, "name": "total", "values": [15, 17]}]}
```

Names pair the observations across revisions, even if source lines changed.
An empty array means no hits. Each probe accepts up to 4,096 hits per case.
Overview lists probes for matching paths, sides and changed
lines. **Test runs** shows all supplied probes, including any outside the
diff. **Values seen** aggregates matching successful, non-flaky
cases by test and probe locations. It reports constants, observed ranges,
signs and sample counts. These are hypotheses over the supplied samples.
They establish no guarantee on other executions. Review reports for private
data before sharing them.

## Which ideas were adapted?

| Research | What to try in Graphite |
| --- | --- |
| RAID | Reach refactorings from a mark in any diff, and compare both versions in Code movement. |
| CG-Diff | Traverse a revision-specific graph and inspect a change in its call context. |
| SEMCIA | Trace possible indirect impact through callers and shared values. |
| Change decomposition | Group the changed functions by calls, or by file. |
| GETTY | Compare properties inferred from supplied integer observations. |
| Collector-Sahab | Collect and inspect values at selected source locations. |
| Review workload and comprehension studies | Predict an outcome, check a caller and request a source-grounded challenge. |

These are independent adaptations. Graphite has no dependency on the
research tools, and their empirical findings have not been replicated here.

## A worked review

[PR #14](https://github.com/AndreiSaldorfean/graphite/pull/14/files) changed
nine files (+507 / −34). Its title describes merge methods. A reviewer who
reads just that title could miss a second change to the move viewer.

| Topic | Files touched | Diff hunks | Lines | Question to answer |
| --- | ---: | ---: | ---: | --- |
| Merge methods | 7 | 15 | +321 / −15 | If a squash conflicts, can the target advance? |
| Move viewer | 3 | 20 | +186 / −19 | Do unchanged lines stay aligned across an in-file move? |

This split is a hand-labelled example using the GitHub patch. The
automatic groups use calls and change kinds, so their counts differ. Each
hunk here occurs once. Both topics touch the README, so the file counts overlap. A file-level
classifier would lose that distinction.

Follow the first question through the PR head.

1. The [dialog](https://github.com/AndreiSaldorfean/graphite/blob/a291d33c4ad006b85faf885fb6140cb2b0811561/src/ui/panes.rs#L834-L839)
   passes the selected method to the [dispatcher](https://github.com/AndreiSaldorfean/graphite/blob/a291d33c4ad006b85faf885fb6140cb2b0811561/src/app.rs#L984-L1011).
2. In [squash_merge](https://github.com/AndreiSaldorfean/graphite/blob/a291d33c4ad006b85faf885fb6140cb2b0811561/src/repo.rs#L638-L659),
   the conflict case returns before checkout or fast-forward. That answers
   the question for this path. It says nothing about a failure after checkout.
3. [The conflict test](https://github.com/AndreiSaldorfean/graphite/blob/a291d33c4ad006b85faf885fb6140cb2b0811561/src/repo.rs#L1151-L1163)
   checks both refs, the active branch and one file. Label this **test present**.
   A passing result requires a matching test run.
4. Switch topics to inspect [alignment](https://github.com/AndreiSaldorfean/graphite/blob/a291d33c4ad006b85faf885fb6140cb2b0811561/src/diff/move_view.rs#L254-L279)
   and its [separate test](https://github.com/AndreiSaldorfean/graphite/blob/a291d33c4ad006b85faf885fb6140cb2b0811561/src/diff/move_view.rs#L712-L732).
   Reviewing the merge path should never mark the viewer changes as reviewed.

## How to evaluate it

- **Correctness.** Exercise one edit in a 1,000-line move, changed spaces
  inside a literal, indentation, renamed files, duplicate functions, same-name
  paths, stale replies and a binary-only change. Require every changed span or
  file event to remain reachable. Check line indexing on both sides.
- **Comprehension.** Compare Diff alone with Diff and Overview on matched, unfamiliar
  patches. Alternate which view participants see first and avoid repeating the
  same patch for a participant. Ask reviewers to predict a specific outcome,
  locate the supporting code, identify callers and find a seeded defect.
- **Decision.** Measure time to a correct explanation, wrong answers, missed
  defects, false reports and file switches. Record timeouts separately.
  Reject a speedup that hides changes or increases misses. Evaluate optional
  AI explanations separately so that navigation gets its own comparison.

## Research credits

These works informed Code movement and Overview. Their authors are credited for their
research. The design choices and the example above are Graphite-specific.
No endorsement or contribution to the existing implementation is implied.

- **Review workload and intent.** Kaia Newman, Christian Bird, Jenna Butler
  and Emerson Murphy-Hill, [Level Up! AI-Driven Challenges and Adaptations to Code Review Practices](https://arxiv.org/abs/2611.18939).
  Their survey motivates giving design and intent a place beside the diff.
- **Comprehension.** Julian Oertel, Jil Klünder and Regina Hebig,
  [The Comprehension Gap in LLM-Assisted Software Development](https://arxiv.org/abs/2611.24216).
  Their experiment motivates testing whether reviewers can find faults and explain changes.
- **Refactoring-aware review.** Rodrigo Brito and Marco Tulio Valente,
  [RAID](https://arxiv.org/abs/2103.11453). Pair moved definitions and foreground
  residual edits. Fewer displayed lines do not establish faster review.
- **Change decomposition.** Marco di Biase, Magiel Bruntink, Arie van Deursen
  and Alberto Bacchelli, [The effects of change decomposition on code review](https://arxiv.org/abs/1805.10978).
  Participants reported fewer false issues without finding more defects.
- **Navigation.** Bimal Raj Gyawali, Devamardeep Hayatpur and Nadia Polikarpova,
  [CG-Diff](https://arxiv.org/abs/2609.32057). Call paths can orient reviewers.
  Preserve changes outside functions and avoid repeated nodes.
- **Impact beyond the diff.** Quinn Hanam, Ali Mesbah and Reid Holmes,
  [Aiding Code Change Understanding with Semantic Change Overview Analysis](https://people.ece.ubc.ca/~amesbah/resources/papers/icsme19.pdf).
  SEMCIA studied JavaScript. A Rust implementation needs its own evaluation.
- **Behavioral hypotheses.** Massimiliano Menarini, Yan Yan and William G. Griswold,
  [Semantics-Assisted Code Review](https://par.nsf.gov/servlets/purl/10061392).
  GETTY compares inferred properties across runs.
- **Runtime evidence.** Khashayar Etemadi, Aman Sharma, Fernanda Madeiral
  and Martin Monperrus, [Augmenting Diffs With Runtime Information](https://arxiv.org/abs/2212.11077).
  Collector-Sahab connects observed values to changed code.

## Reuse and licensing

This implementation was written independently. It imports no
research code, figures, datasets or models. Graphite keeps its
[MIT license](../LICENSE). [Article 1(2) of EU Directive 2009/24/EC](https://eur-lex.europa.eu/eli/dir/2009/24/oj/eng)
distinguishes a program's protected expression from its underlying ideas.
Attribution gives credit. It does not grant permission to redistribute materials.

Before bringing in an artifact, record its upstream URL, exact version, authors,
license and required notices. Check compatibility for the actual distribution,
including commercial builds. If permission is unclear, leave it out or seek
permission. Keep third-party notices separate from these research credits.
No patent review was performed.
