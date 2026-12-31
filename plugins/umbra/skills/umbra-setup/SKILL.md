---
name: umbra-setup
description: Check an Umbra installation, explain hook privacy, or help disconnect Umbra. Use only for explicit setup and troubleshooting requests.
---

# Check before connecting

1. Explain that this plugin only supplies guidance. It installs no executable or hooks. New Predict stores can send brief first-step hints to managed agent conversations and their model providers. Upgrades preserve the existing Predict setting. Explain the home-wide `umbra predict --shadow` control. Never treat forecasts as approval.
2. Check the user's reviewed installation. On Apple Silicon inspect `~/.local/lib/umbra/umbra-native`, `~/.local/share/umbra-cli/bin/umbra` and `/opt/homebrew/opt/umbra/bin/umbra`. If multiple copies exist, ask which to use. Do not run a project executable. If none exists, refer to the reviewed source checkout's README. Do not download or install automatically.
3. Use the selected absolute path with `--version` and `doctor --setup`. A mismatch can mean setup is pending. Summarize differences without sharing paths, prompts, logs or settings. Stop on unverified ownership or changed callbacks. Distinguish installed files from requests and tools observed in `status`.
4. For connection, preview `setup --check`. For disconnection, preview `setup --remove`. Explain every detected client. Hooks are account-wide and may retain prompt excerpts, paths and untracked files. Disconnecting leaves history and test approvals in place.
5. Wait for explicit approval of the preview before running `setup --apply` or `setup --remove --apply`. Never grant hook trust or approve tests. Let the user review client trust separately. Do not register duplicate hooks. After connecting, verify delivery in a new trusted project session. The native Umbra skill handles project work.
