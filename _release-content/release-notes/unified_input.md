---
title: Unified Input
authors: ["@Based-A", "@alice-i-cecile"]
pull_requests: [26918]
---

Input can now be interacted with through a unified interface.
Instead of individually accessing `MessageReader<Keyboard>` or `MessageReader<Gamepad>`, you can now read all input events by accessing `MessageReader<InputMessage>` and the `InputMessage` type.
