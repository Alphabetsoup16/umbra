# Security and privacy

Umbra is a developer preview. Use a reviewed checkout and a trusted project. The launcher points to a stable installed executable. Anyone who can replace it can change what future hooks run. Verify the archive digest through a trusted channel and review every update before installing.

## Report privately

Use the private route for unexpected disclosure of a prompt or file, a hook running outside its intended scope, a bypassed approval or a suspected package integrity problem. If in doubt, report privately first.

On GitHub use **Security → Report a vulnerability** when available. If the button is missing, request a private contact channel from the maintainer without posting details. Wait for confirmation before sending a report. Maintainers must verify that reports reach a monitored inbox before inviting reports.

### Invited testers

**Before every private alpha invitation**, the prospective tester and repository owner must confirm a private, two-way conversation. The owner sends a harmless check phrase, the tester repeats it privately and the owner acknowledges receipt in that conversation. Confirm who to contact if the owner is unavailable. If any step fails, hold the invitation. Never put contact details, check phrases or transcripts in Git or the issue tracker.

Use that confirmed conversation for reports. Start with the affected revision, platform, impact and a minimal synthetic reproduction. Exclude credentials, transcripts, private paths, backups and project data. Revoke exposed credentials through the issuer. If the route stops working, pause testing and re-establish private contact before sending details. Never post sensitive details in an issue, even in a private repository.

If the route is unavailable, request a private conversation with the owner through your original invitation channel. Share no technical details until you have confirmed the recipient. If a credential was exposed, revoke it immediately.

## Maintainer response

Acknowledge privately, reproduce with synthetic data, identify affected builds and agree on a safe disclosure plan. Restrict access to the report. Verify a regression test and a fixed package before announcing remediation. Publish only the information needed to identify affected versions and upgrade safely.

## Boundaries

Hooks are cooperative. Clients may skip them. Never depend on Predict, advisory output or file reservations for access control. Test trust and editing are separate. Review commands, inputs, tooling and privileges before granting either. [Privacy and removal](docs/privacy.md) covers retention and network use.
