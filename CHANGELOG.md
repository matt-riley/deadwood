# Changelog

## [0.1.7](https://github.com/matt-riley/deadwood/compare/v0.1.6...v0.1.7) (2026-12-24)


### Features

* safer partial fixes, web frameworks, baselines and better output ([#20](https://github.com/matt-riley/deadwood/issues/20)) ([8d009fe](https://github.com/matt-riley/deadwood/commit/8d009fe45d4be79beb2374dc8b393d433682ef78))

## [0.1.6](https://github.com/matt-riley/deadwood/compare/v0.1.5...v0.1.6) (2026-12-23)


### Bug Fixes

* **rust:** follow paths into other workspace crates ([#17](https://github.com/matt-riley/deadwood/issues/17)) ([dfb80a6](https://github.com/matt-riley/deadwood/commit/dfb80a66aa6b202a0138821cc28147662eb75260))


### Performance Improvements

* cut scan time and stop reading large assets into memory ([#19](https://github.com/matt-riley/deadwood/issues/19)) ([7748449](https://github.com/matt-riley/deadwood/commit/77484490808abaaa8ae32bd48e008bb036f454f3))

## [0.1.5](https://github.com/matt-riley/deadwood/compare/v0.1.4...v0.1.5) (2026-12-23)


### Bug Fixes

* **rust:** count method calls from files that do not import the type ([#12](https://github.com/matt-riley/deadwood/issues/12)) ([19f4002](https://github.com/matt-riley/deadwood/commit/19f400268c674a9a8e7eea53132d4baae7eefce7))
* **rust:** follow parent modules, globs and re-exports to definitions ([#14](https://github.com/matt-riley/deadwood/issues/14)) ([86f30a5](https://github.com/matt-riley/deadwood/commit/86f30a5b88960511ed2c946839bda5c3f9b304f9))
* **rust:** keep exported items and names captured by format strings ([#15](https://github.com/matt-riley/deadwood/issues/15)) ([5689cae](https://github.com/matt-riley/deadwood/commit/5689caeeba3d63630f9c50a09a5eae16bc113dc0))
* **rust:** treat re-exported library items as public API ([#16](https://github.com/matt-riley/deadwood/issues/16)) ([2069f86](https://github.com/matt-riley/deadwood/commit/2069f86f702784983c1d5f7bf8116c4aec3fcb06))

## [0.1.4](https://github.com/matt-riley/deadwood/compare/v0.1.3...v0.1.4) (2026-12-22)


### Bug Fixes

* **analysis:** resolve language references that caused false findings ([#10](https://github.com/matt-riley/deadwood/issues/10)) ([7ae35ce](https://github.com/matt-riley/deadwood/commit/7ae35ce1c878efba9d4b104cd040aef883fffa91))

## [0.1.3](https://github.com/matt-riley/deadwood/compare/v0.1.2...v0.1.3) (2026-12-13)


### Bug Fixes

* **analysis:** honor file and comment suppressions without hiding unrelated findings ([#7](https://github.com/matt-riley/deadwood/issues/7)) ([26ea02d](https://github.com/matt-riley/deadwood/commit/26ea02ded695293b3fbbf8545c85d72e3c2172a0))
* preserve live code and guard automatic fixes across workspaces ([#9](https://github.com/matt-riley/deadwood/issues/9)) ([92b1547](https://github.com/matt-riley/deadwood/commit/92b15472a25eb6e827f6a6d1f62f47ef71c193e5))

## [0.1.2](https://github.com/matt-riley/deadwood/compare/v0.1.1...v0.1.2) (2026-10-18)


### Features

* **analysis:** add multi-language CLI and semantic Go graphs ([02cc469](https://github.com/matt-riley/deadwood/commit/02cc46923320033f7f4548e65354d787df1d9426))

## [0.1.1](https://github.com/matt-riley/deadwood/compare/v0.1.0...v0.1.1) (2026-10-12)


### Features

* add deadwood analyzer for TypeScript, Go, Rust, and Lua ([fa56847](https://github.com/matt-riley/deadwood/commit/fa5684751a596abed71aaa41174c02f5f619028b))
