# Security policy

Security fixes go into the newest version. There is no guaranteed response time.
Use the toolchain only within its documented limits and do not run arbitrary
untrusted native programs on sensitive hosts. The compiler is not itself a
security sandbox.

Please report suspected security vulnerabilities privately to a repository
maintainer. Use GitHub's private vulnerability reporting under the repository
Security tab if the maintainer has enabled it; otherwise ask the maintainer
through an existing private contact channel how to send the report securely.
Do not open a public issue containing an exploit, private data, or credentials.

Include:

- Exact commit/version, OS and architecture.
- Minimal reproducible source or input, expected and observed behavior.
- Whether the issue affects compilation, generated code, the runtime or
  inference engine, and any known impact.
- Logs with credentials and private information removed.

Maintainers should reproduce, triage and fix the issue before coordinating
public disclosure. A fix should include a regression test where possible.
