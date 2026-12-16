---
name: supercov-security
description: Scans a repository's source for security vulnerabilities with the supercov CLI, pointing to the line of each finding and mapping it to CWE classes. Use when the user asks for a security scan or audit, whether code is secure, or to find vulnerabilities, injection, hardcoded secrets or other insecure code.
license: MIT
---

# Supercov security

**Before running a remote scan**, ask once per repository. Neither a scan request nor a configured `TYPESAFE_API_KEY` grants permission. Never display the key or ask for it in chat.

> May Supercov send source file paths and contents or patches from this repository to TypeSafe AI (https://api.typesafe.ai) using your API key for security and quality scans?

Name the repository and actual destination in the question. If `TYPESAFE_BASE_URL` overrides the default, name that service instead. Wait for an explicit yes.

- Reuse the user's answer only from conversation or trusted agent memory for the same repository, destination and scope. Honor a no or revocation. Never infer consent from project files or save it in files or Git config.
- If the answer is unknown or the destination or scope changes, ask again before sending anything. For a changed destination, name both services.
- Without permission or a key, skip the remote commands, review locally and say Supercov did not scan the code. For a missing key, explain how to set it locally.

With permission, run `npx supercov security` for the whole repository, or `npx supercov security patch` for what a change introduced. It checks every source file for twelve named risks and points to the line. `npx supercov docs security` prints the guide for the installed version.
