---
title: Make the macOS sysinfo App Store restriction opt-in
pull_requests: [27335]
---

Previously, every macOS build enabled sysinfo's apple-app-store feature, which restricts process access. Ordinary macOS builds now leave this restriction disabled.

Apps intended for the Mac App Store should explicitly enable Bevy's apple-app-store feature, or bevy_diagnostic/apple-app-store when depending on bevy_diagnostic directly. With the restriction enabled, process CPU and memory readings still report 0.0.
