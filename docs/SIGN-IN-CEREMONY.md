# Sign-in ceremony (human bridge)

Google refuses password sign-in from headless automation
("This browser or app may not be secure"). Nexus does not evade that.
Instead, the human signs in once, in a headed browser, and Nexus reuses
the resulting session.

## How it works

1. On your own machine (Linux/macOS today; Windows port pending):

   ```bash
   bash scripts/ceremony.sh gemini
   ```

2. A headed Chrome window opens on Gemini with a persistent Nexus
   profile (`~/.nexus/profiles/gemini`, owner-only 0700).
3. You sign in yourself. Your password goes only to Google; Nexus never
   sees, stores, or transmits it.
4. Type `exit` in the terminal. Nexus closes Chrome gracefully so the
   session flushes to the profile.
5. From then on, headless Nexus reuses the signed-in session:

   ```bash
   nexus --jsonl --profile gemini
   ```

## Security notes

- The profile directory **is** a session credential. Treat it like a
  password: never commit it, never share it, back it up encrypted.
- Chrome cookie encryption is OS-bound (DPAPI on Windows, keyring/basic
  on Linux, Keychain on macOS). A profile created on one OS generally
  does **not** decrypt on another, so run the ceremony on the same
  machine/OS where Nexus will automate, or re-run it after moving.
- Worker (grant) mode refuses `--profile`/`--headed`: granted authority
  must never silently inherit a human session.
- Revoke anytime: sign out in the profile, or delete
  `~/.nexus/profiles/<name>`, or revoke the session from your Google
  account security page.

## Verified

- Profile persistence proof (2026-12-18): cookie set in run 1 is echoed
  after a full Nexus restart with the same profile; ephemeral profiles
  persist nothing.
- Gemini automation proof (signed-out): navigate/discover/fill/press/
  extract all work against real gemini.google.com; image generation
  requires the signed-in session this ceremony provides.
