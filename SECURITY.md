# Security

## Which versions get fixes

Only the newest release.

## Reporting a problem

**Please do not open a public issue.** Report it privately on GitHub: open the repository's **Security** page and
choose **Report a vulnerability**, or go to https://github.com/atoharo/assistant-jv/security/advisories/new

Say what you found, how to repeat it, and which version and system you use. Do not send real access tokens,
passwords or pictures of private screens: use made-up data. This is a volunteer project, so we cannot promise a
time, but we will answer as soon as we can, and credit you if you want.

The same private form can be used for a privacy question that should not be public.

## What counts

The app sees the screen, uses the mouse and keyboard, and holds a sign-in to a ChatGPT account. These matter most:

- a web page, document, connected service or nearby voice making the app act without the person's yes;
- a risky action done without the question that should come first;
- access tokens, screen pictures or what was said ending up in a log, a file others can read, or a wrong server;
- a blocked window being seen or used;
- a changed download (speech models or a new version) being accepted.

That an AI model can be wrong or tricked is a known limit, described in legal/TERMS.md. A way to turn that into a
risky action without a question is a security problem: please report it.

Problems in Veilrig itself can also be reported to that project: https://github.com/Samad126/veilrig/security
