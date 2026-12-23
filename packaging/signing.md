# Signing the Windows program

GiCo's Windows program is not signed, so SmartScreen warns about it.
[SignPath Foundation](https://signpath.org/) signs open source programs for free.
Nobody has applied yet. This is what [its conditions](https://signpath.org/terms)
ask for, as read on 2026-12-22 (they are marked as a draft).

| Condition | GiCo |
| --- | --- |
| An open source licence approved by the OSI, for every part | Yes: MIT and Apache-2.0. CI checks the libraries |
| Maintained, and already released in the form to be signed | After 0.5.0 is published with a Windows program |
| Described on its download page | Yes, in the README and the release notes |
| Built from the source in a way that can be verified | Yes, by GitHub Actions. SignPath has to be added to the workflow |
| The product name and version are in the program's properties | **Missing.** It needs a build script and one more build dependency |
| Two-factor sign-in for everyone, at GitHub and SignPath | To be checked by the owner |
| Roles: authors, reviewers, approvers | To be written down. One person can have all three |
| A "Code signing policy" on the project's page | **Missing.** Text below |
| Instructions to uninstall | Yes, in `docs/guide.md` |
| No features that look for or use security holes | GiCo has none. It checks commands before they run |

Things to know before applying:

- The certificate belongs to SignPath Foundation, so Windows shows it as the
  publisher and not GiCo. It can be withdrawn if the conditions are not met.
- Every release needs a manual approval at SignPath.
- A signature does not remove the SmartScreen warning at once. That also depends on
  how many people have downloaded the file.

The policy that the README would need:

> **Code signing policy.** Free code signing provided by SignPath.io, certificate by
> SignPath Foundation. Committers, reviewers and approvers: the owner of this
> repository. Privacy: this program will not transfer any information to other
> networked systems unless specifically requested by the user or the person
> installing or operating it. See "What leaves your computer" for OpenAI.

To apply: publish 0.5.0, add the two missing parts, then fill in the form at
<https://signpath.org/apply>.
