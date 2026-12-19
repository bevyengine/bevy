---
title: "`ShaderBuffer` records are typed"
pull_requests: []
---

`ShaderBuffer` has a new public field, `element_type`. Code that builds a `ShaderBuffer` with a struct literal needs `element_type: None` or `..default()`.
