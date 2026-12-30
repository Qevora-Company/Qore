# Qore human and AI coding trial

The trial tests functional correctness on six independent tasks: clamping,
GCD, fixed-array run length, digit sum, primality and in-place rotation.
It is not a general coding benchmark or evidence that a model became smarter.
The same compiler, seed, task sheet, language documentation and time budget
must be used for each participant. The reference submissions are solely for
maintainer/CI smoke testing; do not give them to participants.

## Participant setup

1. Build the exact recorded revision: `cargo build --locked --release -p qore`.
2. Generate the task sheet with `python benchmarks/coding_trial.py --prompts`.
3. Provide the task sheet and [language reference](spec/language.md) to one
   human and Claude separately. Each writes six files in their own directory.
   Do not reveal evaluator-generated test cases or reference solutions.
4. Record first-attempt elapsed authoring time, model name/version (if any),
   tools available, revisions/attempts and whether compiler feedback was used.
   Run an identical follow-up round with compiler diagnostics if desired.
5. Evaluate both using the same privately chosen integer seed; record the
   seed after collecting submissions for reproducibility.

Example (Linux; Windows use `target/release/qore.exe`):

    python benchmarks/coding_trial.py --qore target/release/qore --submissions submissions/human --participant human --seed 47291 --output human.json
    python benchmarks/coding_trial.py --qore target/release/qore --submissions submissions/claude --participant claude --seed 47291 --output claude.json

The report records tasks passed, individual test cases passed, compile and
native process wall times, compiler executable SHA-256, and errors. Optional
`--compiler-commit`, `--authoring-seconds`, and `--attempt` record externally
measured information; the harness does not infer it. Every task has edge-heavy and
seed-generated cases from independent Python oracles. A wrong number of
printed lines, compilation failure, nonzero exit or timeout cannot earn a
task pass. The trial does not measure authoring time, token usage, or
reasoning directly. Record these separately. The evaluation fixtures and
generator are public, so a private seed helps vary cases but does not make
this a secret benchmark. Always use new tasks to evaluate generalization.

Only execute trusted submissions, or run the entire evaluation in an
isolated disposable VM without credentials or network access. The process
timeout is not a security sandbox. No model API keys or cloud services
are required.

To compare Rust/Blood authoring fairly later, implement independently
validated wrappers with the same task contracts and test inputs. Do not
compare the Qore trial's scores against unrelated benchmarks, or claim a
language-wide win from a six-task exercise.
