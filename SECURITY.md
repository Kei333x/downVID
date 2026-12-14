# Security policy

downVID stores sign-in cookies and runs external programs, so security reports are taken seriously.

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private reporting instead: on the repository page open
**Security → Report a vulnerability**. Describe what you found, how to reproduce it and which version or
commit you tested.

You can expect a first reply within a week. Only the latest version on the `main` branch is supported.

## Scope

In scope: anything that lets a web page, a downloaded file or another local user read saved cookies, run
code, or write outside the chosen download folder.

Out of scope: vulnerabilities in yt-dlp, FFmpeg or Deno themselves (report them to those projects), and
sites that stop working because they changed.
