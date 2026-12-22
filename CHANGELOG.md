# Changelog

## [1.16.0](https://github.com/techguysServers/the-librarian/compare/v1.15.0...v1.16.0) (2026-12-22)


### Features

* set up a cloud environment without a config repo ([#43](https://github.com/techguysServers/the-librarian/issues/43)) ([daf9aeb](https://github.com/techguysServers/the-librarian/commit/daf9aebfd2f6f2fea10bc6f9b506ffaf69c424b1))

## [1.15.0](https://github.com/techguysServers/the-librarian/compare/v1.14.1...v1.15.0) (2026-12-22)


### Features

* install the skills Milestone serves, without a GitHub token ([#38](https://github.com/techguysServers/the-librarian/issues/38)) ([c205859](https://github.com/techguysServers/the-librarian/commit/c20585943927f59fb21b2c6f48f3d24481c9c79b))

## [1.14.1](https://github.com/techguysServers/the-librarian/compare/v1.14.0...v1.14.1) (2026-12-22)


### Bug Fixes

* turn background updates on right after an update, stop calling another repo's plugin newer ([#40](https://github.com/techguysServers/the-librarian/issues/40)) ([12141fc](https://github.com/techguysServers/the-librarian/commit/12141fc68e72fb5d15e7948a4eeaa589dd45d15b))

## [1.14.0](https://github.com/techguysServers/the-librarian/compare/v1.13.1...v1.14.0) (2026-12-22)


### Features

* librarian keeps itself and the skills up to date in the background ([#35](https://github.com/techguysServers/the-librarian/issues/35)) ([689cb6e](https://github.com/techguysServers/the-librarian/commit/689cb6e7cd2de41749ebf82ac9fe89f428762bf5))


### Bug Fixes

* send every session again after a correction ([#37](https://github.com/techguysServers/the-librarian/issues/37)) ([53c17a7](https://github.com/techguysServers/the-librarian/commit/53c17a7aa6536e6d655717dd1c57a31ec94d0c4a))

## [1.13.1](https://github.com/techguysServers/the-librarian/compare/v1.13.0...v1.13.1) (2026-12-22)


### Bug Fixes

* never count a wait as active time ([#34](https://github.com/techguysServers/the-librarian/issues/34)) ([eef2276](https://github.com/techguysServers/the-librarian/commit/eef227600d7cc93f836223d1d3db4a28d9ca28a8))

## [1.13.0](https://github.com/techguysServers/the-librarian/compare/v1.12.0...v1.13.0) (2026-12-21)


### Features

* report how long the agents were working ([#31](https://github.com/techguysServers/the-librarian/issues/31)) ([7f5223d](https://github.com/techguysServers/the-librarian/commit/7f5223d76917c8587c0f5d50142b882a38ccaddc))

## [1.12.0](https://github.com/techguysServers/the-librarian/compare/v1.11.0...v1.12.0) (2026-12-21)


### Features

* librarian cloud setup runs each repo's scripts/cloud-setup.sh, and installs the prebuilt release ([#29](https://github.com/techguysServers/the-librarian/issues/29)) ([3b83f64](https://github.com/techguysServers/the-librarian/commit/3b83f645fe93601a97c9f2e180315169dcefcb18))

## [1.11.0](https://github.com/techguysServers/the-librarian/compare/v1.10.0...v1.11.0) (2026-12-21)


### Features

* report skills used and cloud session health to Milestone ([#28](https://github.com/techguysServers/the-librarian/issues/28)) ([754e09f](https://github.com/techguysServers/the-librarian/commit/754e09fdc23347ea7bbbd0684c3e93992e6e0f85))

## [1.10.0](https://github.com/techguysServers/the-librarian/compare/v1.9.0...v1.10.0) (2026-12-21)


### Features

* librarian papercut and librarian report, so corrections become checks ([#25](https://github.com/techguysServers/the-librarian/issues/25)) ([7f2b251](https://github.com/techguysServers/the-librarian/commit/7f2b251b65d4063b90f535699c2e0ec095efdde4))


### Bug Fixes

* trust the certificates in SSL_CERT_FILE, so cloud sessions can update ([#27](https://github.com/techguysServers/the-librarian/issues/27)) ([a373103](https://github.com/techguysServers/the-librarian/commit/a373103b8057f1723e6676a9f753274d96892112))

## [1.9.0](https://github.com/techguysServers/the-librarian/compare/v1.8.0...v1.9.0) (2026-12-17)


### Features

* skip the Claude copy of what Claude's native plugin already loads ([#23](https://github.com/techguysServers/the-librarian/issues/23)) ([7692872](https://github.com/techguysServers/the-librarian/commit/7692872cb532211f2ca0674a4a012a7ae1ea3595))

## [1.8.0](https://github.com/techguysServers/the-librarian/compare/v1.7.0...v1.8.0) (2026-12-15)


### Features

* new team skills reach every session without a manual update ([#21](https://github.com/techguysServers/the-librarian/issues/21)) ([bf5e86f](https://github.com/techguysServers/the-librarian/commit/bf5e86f64140620d6cf61c27f69969812d1963b7))

## [1.7.0](https://github.com/techguysServers/the-librarian/compare/v1.6.0...v1.7.0) (2026-12-14)


### Features

* librarian pull, and cloud sessions tell the agent how to get skills saved later ([#20](https://github.com/techguysServers/the-librarian/issues/20)) ([4235d3e](https://github.com/techguysServers/the-librarian/commit/4235d3eb077f18e7ed8840e5d4e9b51d972e9774))


### Bug Fixes

* cloud sessions install and update librarian from crates.io ([#18](https://github.com/techguysServers/the-librarian/issues/18)) ([b8ee280](https://github.com/techguysServers/the-librarian/commit/b8ee2801745815ff94103bf4bd3ab70ac98690ab))

## [1.6.0](https://github.com/techguysServers/the-librarian/compare/v1.5.1...v1.6.0) (2026-12-10)


### Features

* librarian cloud setup / cloud session for Claude Code cloud environments ([#16](https://github.com/techguysServers/the-librarian/issues/16)) ([ed4fbc0](https://github.com/techguysServers/the-librarian/commit/ed4fbc04baf44fcf028bf69b4ff778eaf1a62bd3))

## [1.5.1](https://github.com/techguysServers/the-librarian/compare/v1.5.0...v1.5.1) (2026-12-10)


### Bug Fixes

* clear cloud token steps for agents, one warning per duplicating plugin ([#14](https://github.com/techguysServers/the-librarian/issues/14)) ([4676860](https://github.com/techguysServers/the-librarian/commit/4676860924784826f78b6985cc6fa1f32f25e94b))

## [1.5.0](https://github.com/techguysServers/the-librarian/compare/v1.4.0...v1.5.0) (2026-12-10)


### Features

* self-update, and tell the agent when a newer librarian is out ([#12](https://github.com/techguysServers/the-librarian/issues/12)) ([c0da6a0](https://github.com/techguysServers/the-librarian/commit/c0da6a09a7cff3106d8477ac1b20a2c2cac30a1a))

## [1.4.0](https://github.com/techguysServers/the-librarian/compare/v1.3.0...v1.4.0) (2026-12-10)


### Features

* report Claude Code token usage to Milestone ([#10](https://github.com/techguysServers/the-librarian/issues/10)) ([f078527](https://github.com/techguysServers/the-librarian/commit/f078527352cab04909957024e67da3f713e2272b))

## [1.3.0](https://github.com/techguysServers/the-librarian/compare/v1.2.0...v1.3.0) (2026-12-08)


### Features

* add `librarian claude-settings` for Claude Code's sandbox and permissions ([e03c685](https://github.com/techguysServers/the-librarian/commit/e03c68554d501a7836274162667352eb84a349d6))
* ship the librarian skill inside the binary ([dec532b](https://github.com/techguysServers/the-librarian/commit/dec532b6928b6bd9729ec330ead622b1e63a9181))
* **sync:** warn when Claude Code was never set up for librarian ([#5](https://github.com/techguysServers/the-librarian/issues/5)) ([8c9105c](https://github.com/techguysServers/the-librarian/commit/8c9105ca117115f43a234bd413deed3ddc70fdcf))
* worktree command, status --remote-ttl cache, unknown-key warnings ([f1dac43](https://github.com/techguysServers/the-librarian/commit/f1dac4358536f93b53aa4810dbead5155afe6dc8))


### Bug Fixes

* **claude-settings:** let Claude's file tools write the config folder ([#3](https://github.com/techguysServers/the-librarian/issues/3)) ([cd7ea84](https://github.com/techguysServers/the-librarian/commit/cd7ea846584c6cc7b110dfb66048647f1031372d))
* **discovery:** install only the skills a marketplace plugin lists ([3af4b34](https://github.com/techguysServers/the-librarian/commit/3af4b3436c4cd93c8f740be9045ed18e88cc3db8))
* hide credentials in git errors, point to LIBRARIAN_HOME without a home folder ([1cadf37](https://github.com/techguysServers/the-librarian/commit/1cadf373fabcdbf31de9ce4ca21dcfcd09188cc2))
* **sync:** name the path in permission errors and hint at claude-settings ([#4](https://github.com/techguysServers/the-librarian/issues/4)) ([c71704e](https://github.com/techguysServers/the-librarian/commit/c71704e88ff7de73bf62a5154ae380589cd4eef6)), closes [#2](https://github.com/techguysServers/the-librarian/issues/2)
