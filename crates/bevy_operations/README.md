# Bevy Operations

[![License](https://img.shields.io/badge/license-MIT%2FApache-blue.svg)](https://github.com/bevyengine/bevy#license)
[![Crates.io](https://img.shields.io/crates/v/bevy_operations.svg)](https://crates.io/crates/bevy_operations)
[![Downloads](https://img.shields.io/crates/d/bevy_operations.svg)](https://crates.io/crates/bevy_operations)
[![Docs](https://docs.rs/bevy_operations/badge.svg)](https://docs.rs/bevy_operations/latest/bevy_operations/)
[![Discord](https://img.shields.io/discord/691052431525675048.svg?label=&logo=discord&logoColor=ffffff&color=7389D8&labelColor=6A7EC2)](https://discord.gg/bevy)

Named operations: the layer tools register their commands with, so buttons, menus and extensions can run them by id. Each has an id, a label, a description, availability with a reason, and an undo declaration. Operations sit above input and are not an input system.
