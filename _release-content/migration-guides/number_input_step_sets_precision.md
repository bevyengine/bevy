---
title: "`NumberInputStep` can override a `NumberInputPrecision` when misconfigured"
pull_requests: [26910]
---

`FeathersNumberInput` has two optional component parameters: `NumberInputStep`, which controls how much each click of the chevron increments the value, and `NumberInputPrecision`, which controls the number of decimal points (etc.) shown.

Previously, if the step was too small relative to the precision, incrementing/decrementing could fail, as the *shown* value
is always the true value.
Now, in the case of an incompatible step, the step size will take priority, and override the given precision, with a warning.

If you encounter this warning, you should double-check your settings, and either increase the precision to match the scale of the step, or increase the step size to match your intended precision.
