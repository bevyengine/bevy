---
title: "`generate_environment_map_light` now runs in `PostUpdate`"
pull_requests: [26860]
---

`generate_environment_map_light`, the system that turns a `GeneratedEnvironmentMapLight` into an `EnvironmentMapLight`, has moved from `Update` to `PostUpdate`.
It now runs before `SimulationLightSystems::AssignLightsToClusters`, so the generated `EnvironmentMapLight` is visible to light probe clustering in the same frame.

This removes system order ambiguities between this system and user systems in `Update` that access `GeneratedEnvironmentMapLight` or `EnvironmentMapLight`.

If you ordered your own systems against `generate_environment_map_light`, move them to `PostUpdate` (or order them against `SimulationLightSystems::AssignLightsToClusters` instead).
Systems in `Update` that add or modify a `GeneratedEnvironmentMapLight` no longer need any ordering: they always run before it.
