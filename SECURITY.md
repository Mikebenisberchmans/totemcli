# Security policy

Report issues affecting the current development version. Include the commit, platform, affected feature and a minimal synthetic reproduction. Examples include unintended writes, disclosure of private context, unapproved model calls or a verification result that can be bypassed.

Use **Security → Report a vulnerability** on GitHub when available. If you cannot see the private reporting option, contact the maintainer through an existing private channel. If you have no private channel, open an issue with only a request to arrange one. Withhold technical details until a private channel is established.

Keep tokens, cookies, real prompts, source files, account identifiers, session data and unredacted logs out of public issues, screenshots and pull requests. If you exposed a credential, revoke or rotate it through the provider immediately.

## For maintainers

Before opening the repository to the public, enable GitHub private vulnerability reporting, verify the intake flow from a contributor account and review repository history for sensitive material. Confirm the CI checks on the default branch and require them in the branch rules. Keep Actions workflows read-only and pin external actions to reviewed commit IDs.
