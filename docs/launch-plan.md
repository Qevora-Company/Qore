# Qore public launch plan

## Positioning

Qore is a native, checked programming language with compiler-assisted
navigation/context for AI developers and an experimental native inference
engine. The first public release should be an honest **developer preview**,
not a claim that Qore already replaces Rust or Blood. Publish what works,
what is measured and what is not yet implemented.

## Before announcement

1. Follow [release readiness](public-release.md): exact tagged commit must
   pass Linux and Windows checks, package verification and clean installation.
2. Review licensing and attribution, repository history, secrets, name/brand
   availability, supported hardware and known limits. Obtain maintainer
   approval to merge, tag and publish.
3. Make a five-minute getting-started path: install, hello world, native
   compilation, checked diagnostics, Qore editor LSP and an AI context demo.
4. Provide no-model-download compiler examples and separate optional
   real-Qwen/benchmark instructions. Archive raw comparative benchmark data.
5. Provide contribution and security instructions; choose an issue triage
   process and keep a public roadmap.

## Launch sequence

- **Launch day:** GitHub release with checked packages, manifest, changelog,
  source and examples; a short recorded demo showing code compiling and a
  real measured AI workload. Use the landing page and repository as the
  canonical technical source.
- **First week:** share one honest technical introduction on developer
  communities that permit project announcements (Hacker News Show HN,
  relevant Reddit communities, Rust/Blood communities only where permitted),
  and Qevora's existing social channels. Invite benchmark reproduction,
  issues and contributions. Avoid spam, fake stars and unsupported claims.
- **Weeks 2–4:** publish one engineering write-up each week (ownership,
  optimizer, inference or developer tools), maintain a small issue queue
  and fix onboarding failures. Offer clearly scoped beginner issues with
  tests and maintain a changelog.
- **Following releases:** share independently reproducible comparisons,
  document compatibility changes, publish an example project and invite
  maintainers from related tooling communities to review the work.

## Success measures (targets, not guarantees)

Track installs/downloads, successful first builds, external issues/PRs,
independent benchmark reproductions and returning contributors. Report
actual figures after launch; initial targets might be 100 successful
downloads, 10 external developers trying it, and 3 reproducible external
feedback reports in the first month. Growth is more valuable when
developers can actually build and use the language.

## Message to communicate

"Qore: a native language for people and AI coding tools, with checked
execution, semantic compiler interfaces and an experimental model runtime.
Try the developer preview and help us validate it."

Do not advertise a universal Rust/Blood speed win unless equivalent
workloads and broad independent evidence establish it. Preview releases
may be useful even before all planned stable features are implemented.
