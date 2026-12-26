# Branch Review overview

Open **Review → Overview** to inspect the branch head against its merge base.
Graphite works on committed snapshots. The latest commit subject is a clue
to intent and opens the commit. It may describe only part of the branch.

## Follow a change

1. Search for a symbol, path or kind of change. Connected functions appear
   together, with tests and other callers linked from the selected item.
   **Ungroup** switches to path order. Use **Diff** for the complete file list.
2. Select an item to see its signature, possible callers and source excerpts.
   Click an old or new location for the full diff. Locations are one-based in
   the interface. A preview shows up to seven lines of 240 characters each.
3. For moves, **Compare move** opens both ends in Code movement. Its current
   filters still apply. The overview includes filtered moves and links both
   sides independently. Similarity helps describe a pairing. Equality also
   checks indentation, literal whitespace, CRLF and final newlines. Review
   encoding warnings manually. Identical moved text can still behave differently.
4. Turn on **Search unchanged callers** to inspect candidate calls outside the
   diff. Expand a result for the line of source at the branch head. The scan
   stops after 3,000 additional files or at the 64 MiB budget. It runs locally.

### How groups work

[The analysis](../src/review/overview.rs) assigns changed lines to a move,
a function or a fallback range. File-only changes, including binary files
and renames, remain visible. A background worker parses changed Rust and C
files on both sides and reuses results for identical blobs within a pass.
Other languages retain textual changes and Git move detection. Files over
2 MiB, invalid UTF-8 and parse failures skip the structural pass.

[The visitor](../src/review/symbols.rs) looks for definitions, signatures,
call expressions and test markers. A signature comparison includes spelling
and whitespace. Related groups are connected components of candidate calls
and extraction links. A possible extraction requires a moved fragment from
the caller into a new function and a changed call in that caller.

Names are matched within a language and revision. Duplicate targets in
changed files are omitted. Scope, overloads, module aliases, macros, dynamic
dispatch, function pointers and unchanged definitions can produce missing or
incorrect links. The wider search checks unchanged callers against the
definitions from the diff. Use these links for navigation. A compiler
can resolve additional details.
No action in Overview marks files reviewed.

## Explain a selection

Configure an assistant under **Settings → AI Review**, then click
**Explain selection**. The assistant receives the review context, including
file names and notes, plus up to twelve numbered locations and bounded
source excerpts. It can read the repository using the configured command.
Check that command and its data handling before using it on private code.
Graphite itself needs no model to build the overview.

Click a returned reference such as `[E1]` below the answer to inspect the
supplied location. The reference shows what the model cited. It cannot
establish that the conclusion is correct. Suggestions stay in chat until
you choose **Add comment** or **Create task**. Only tasks you create can
block a merge. Unmatched paths and invalid lines cannot become notes.
Changing the comparison clears the current chat, pending suggestions,
overview and imported observations. Saved notes stay with their branch.

## Compare recorded behavior

Select **Test runs → Copy JSON template**, fill in both reports and paste
the JSON into the input. Click **Compare reports**. Graphite runs no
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
- **Comprehension.** Compare today's Review with Overview on matched, unfamiliar
  patches. Alternate which view participants see first and avoid repeating the
  same patch for a participant. Ask reviewers to predict a specific outcome,
  locate the supporting code, identify callers and find a seeded defect.
- **Decision.** Measure time to a correct explanation, wrong answers, missed
  defects, false reports and file switches. Record timeouts separately.
  Reject a speedup that hides changes or increases misses. Evaluate optional
  AI explanations separately so that navigation gets its own comparison.

## Research credits

These works informed the Overview design. Their authors are credited for their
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
  [Aiding Code Change Understanding with Semantic Change Impact Analysis](https://people.ece.ubc.ca/~amesbah/resources/papers/icsme19.pdf).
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
