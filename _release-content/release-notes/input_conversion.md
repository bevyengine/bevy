---
title: Input Mocking
authors: ["@Based-A", "@alice-i-cecile"]
pull_requests: [26918]
---

Input control types can now be simulated from other input control types.
Create a "mock" input type by creating a `ConvertedControl`, pair it with the `Control` type you want to simulate, and then insert it into the `ConvertedInputs` resource.
`ConvertedControl` comes with a plethora of sensible default variants (`Axis` to `Button`, `DualAxis` to `Delta`), along with a generic variant for each `Control` variant for further fine-tuning.
