# Security policy

Report issues affecting the current development version. Include the commit, platform, affected feature and a minimal synthetic reproduction. Examples include unintended writes, disclosure of private context, unapproved model calls or a verification result that can be bypassed.

Use [GitHub’s private vulnerability report form](https://github.com/brandontautuan/totemcli/security/advisories/new). If you cannot see the private reporting option, contact the maintainer through an existing private channel. If you have no private channel, open an issue with only a request to arrange one. Withhold technical details until a private channel is established.

Keep tokens, cookies, real prompts, source files, account identifiers, session data and unredacted logs out of public issues, screenshots and pull requests. If you exposed a credential, revoke or rotate it through the provider immediately.

## For maintainers

Keep private vulnerability reporting available and use the advisory to coordinate fixes. Review changes for sensitive material. Require the CI checks on the default branch. Keep Actions workflows read-only and pin external actions to reviewed commit IDs.
