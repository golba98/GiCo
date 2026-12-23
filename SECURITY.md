# Security

## Report a problem

Please do not open a public issue for a security problem. Use
[Report a vulnerability](https://github.com/golba98/GiCo/security/advisories/new)
on GitHub, which only the maintainers can read. Describe what happens, the GiCo
version (`gico --version`) and the steps to repeat it. Remove passwords and keys
first.

Fixes go into the newest release. Older versions are not updated.

## What counts

- A command runs without your approval, or a different command runs than the one
  shown.
- A command that destroys data gets no warning.
- A file, a project or a model's answer makes GiCo do one of these things.
- A password or key reaches a model, or anything reaches OpenAI that the
  [guide](docs/guide.md#what-leaves-your-computer) does not mention.

## What GiCo does not promise

Checking commands is a safety net and not a sandbox. An approved command runs with
your full rights. GiCo cannot recognise every dangerous command or every secret, so
read a command before you approve it.
