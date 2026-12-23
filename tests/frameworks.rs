//! Component formats, platform modules and tools that web projects rely on.
mod common;
use common::{Fixture, has};
use deadwood_cli::{discover, fix, model::Report, report, resolve};

fn kinds<'a>(r: &'a Report, kind: &str) -> Vec<&'a str> {
    r.findings
        .iter()
        .filter(|f| f.kind == kind)
        .map(|f| f.name.as_str())
        .collect()
}
fn names(r: &Report) -> Vec<(&str, &str)> {
    r.findings
        .iter()
        .map(|f| (f.kind.as_str(), f.name.as_str()))
        .collect()
}

#[test]
fn astro_components_take_part_in_reachability() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"dependencies":{"astro":"1","used":"1","clientlib":"1","font":"1","unused":"1"}}"#,
        ),
        (
            "src/pages/index.astro",
            "---\nimport Card from '../components/Card.astro';\nimport { title } from '../lib/site';\nimport 'used';\nif (!title) return Astro.redirect('/x');\n---\n<!-- <script>import './commented'</script> -->\n<Card title={title} />\n<script>\n  import { start } from '../lib/client';\n  import 'clientlib';\n  start();\n</script>\n<script src=\"../lib/external.ts\"></script>\n<script is:inline src=\"/public.js\"></script>\n<script is:inline>import('/runtime.js')</script>\n<script type=\"application/ld+json\" set:html={JSON.stringify({ a: '>' })} />\n<style>@import 'font/index.css'; body { color: red }</style>\n",
        ),
        (
            "src/components/Card.astro",
            "---\nexport interface Props { title: string }\n---\n<p>{Astro.props.title}</p>\n",
        ),
        ("src/components/Dead.astro", "<p>dead</p>\n"),
        ("src/pages/_partial.astro", "<p>not a route</p>\n"),
        (
            "src/lib/site.ts",
            "export const title = 'x';\nexport const deadExport = 1;\n",
        ),
        ("src/lib/client.ts", "export const start = () => {};\n"),
        ("src/lib/external.ts", "console.log(1);\n"),
        ("src/lib/dead.ts", "console.log(1);\n"),
    ]);
    let r = f.report();
    assert_eq!(
        names(&r),
        [
            ("unused_dependency", "unused"),
            ("unused_export", "deadExport"),
            ("unused_file", "src/components/Dead.astro"),
            ("unused_file", "src/lib/dead.ts"),
            ("unused_file", "src/pages/_partial.astro"),
        ],
        "{:?}",
        r.findings
    );
    assert!(r.complete, "{:?}", r.diagnostics);
}

#[test]
fn vue_and_svelte_scripts_are_read() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"src/main.ts","dependencies":{"vue":"1","svelte":"1","pinia":"1"}}"#,
        ),
        (
            "src/main.ts",
            "import App from './App.vue'; import Page from './Page.svelte'; import { helper } from './Page.svelte'; console.log(App, Page, helper);",
        ),
        (
            "src/App.vue",
            "<script lang=\"ts\">\nexport default { name: 'App' }\n</script>\n<script setup lang=\"ts\" generic=\"T extends Array<string>\">\nimport Button from './Button.vue'\nimport * as icons from './icons'\nimport { Status } from './status'\nimport { defineStore } from 'pinia'\nconst props = defineProps<{ a: string }>()\n</script>\n<template>\n  <Button :state=\"Status.On\"><icons.Home /></Button>\n  <component :is=\"load(() => import('./Lazy.vue'))\" />\n</template>\n",
        ),
        (
            "src/Button.vue",
            "<template><button/></template>\n<script src=\"./button-logic.ts\"></script>\n",
        ),
        ("src/button-logic.ts", "export default {};\n"),
        ("src/Lazy.vue", "<template><p/></template>\n"),
        (
            "src/icons.ts",
            "export const Home = 1;\nexport const Away = 2;\n",
        ),
        ("src/status.ts", "export enum Status { On, Off }\n"),
        (
            "src/Page.svelte",
            "<script context=\"module\" lang=\"ts\">\n  export const helper = 1;\n</script>\n<script lang=\"ts\">\n  import Child from './Child.svelte';\n  export let name: string;\n  $: upper = name.toUpperCase();\n</script>\n{#each [1] as n}<Child {n} />{/each}\n",
        ),
        ("src/Child.svelte", "<p>child</p>\n"),
        ("src/Orphan.svelte", "<p>orphan</p>\n"),
    ]);
    let r = f.report();
    assert_eq!(
        names(&r),
        [
            ("unused_enum_member", "Status.Off"),
            ("unused_export", "Away"),
            ("unused_file", "src/Orphan.svelte"),
        ],
        "{:?}",
        r.findings
    );
    assert!(r.complete, "{:?}", r.diagnostics);
}

#[test]
fn a_namespace_passed_whole_in_a_template_keeps_its_exports() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"src/main.ts","dependencies":{"vue":"1"}}"#,
        ),
        (
            "src/main.ts",
            "import App from './App.vue'; console.log(App);",
        ),
        (
            "src/App.vue",
            "<script setup>\nimport * as icons from './icons'\nconsole.log(icons.Home)\n</script>\n<template><X :icons=\"icons\" /></template>\n",
        ),
        (
            "src/icons.ts",
            "export const Home = 1;\nexport const Away = 2;\n",
        ),
    ]);
    let r = f.report();
    assert!(names(&r).is_empty(), "{:?}", r.findings);
}

#[test]
fn component_findings_point_at_the_original_line() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"src/main.ts","dependencies":{"vue":"1"}}"#,
        ),
        (
            "src/main.ts",
            "import App from './App.vue'; console.log(App);",
        ),
        (
            "src/App.vue",
            "<template>\n  <p>é — ok</p>\n</template>\n\n<script>\nimport './gone'\nimport 'undeclared'\n</script>\n",
        ),
    ]);
    let r = f.report();
    let at = |kind: &str| {
        r.findings
            .iter()
            .find(|f| f.kind == kind)
            .map(|f| (f.file.as_str(), f.line, f.name.as_str()))
    };
    assert_eq!(at("unresolved"), Some(("src/App.vue", 6, "./gone")));
    assert_eq!(
        at("unlisted_dependency"),
        Some(("src/App.vue", 7, "undeclared"))
    );
}

#[test]
fn unreadable_component_scripts_make_the_analysis_incomplete() {
    for script in [
        "<script>\nimport {{ from\n</script>\n",
        "<script lang=\"coffee\">\nx = require './y'\n</script>\n",
    ] {
        let f = Fixture::new(&[
            ("package.json", r#"{"main":"src/main.ts"}"#),
            ("src/main.ts", "import './App.vue';"),
            ("src/App.vue", script),
        ]);
        let r = f.report();
        assert!(!r.complete, "{script}: {:?}", r.diagnostics);
    }
}

#[test]
fn suppressions_work_in_component_markup() {
    let f = Fixture::new(&[
        ("package.json", r#"{"main":"src/main.ts"}"#),
        ("src/main.ts", "console.log(1);"),
        (
            "src/Kept.vue",
            "<!-- deadwood-ignore: unused_file -->\n<template><p/></template>\n",
        ),
        ("src/Dead.vue", "<template><p/></template>\n"),
    ]);
    let r = f.report();
    assert_eq!(kinds(&r, "unused_file"), ["src/Dead.vue"]);
}

#[test]
fn a_configured_compiler_wins_over_the_built_in_reader() {
    let f = Fixture::new(&[
        (
            "deadwood.toml",
            "[compilers]\nvue = \"sed 's/hidden/shown/'\"\nmdx = \"cat\"\n",
        ),
        ("package.json", r#"{"main":"src/main.ts"}"#),
        ("src/main.ts", "import './App.vue';"),
        ("src/App.vue", "import './hidden';\n"),
        ("src/page.mdx", "export {};\n"),
        ("src/shown.ts", "console.log(1);"),
        ("src/hidden.ts", "console.log(1);"),
    ]);
    let project =
        discover::discover_with(f.path(), None, true, |c| c.allow_compilers = true).unwrap();
    let r = report::build(&project, &resolve::build(&project));
    assert_eq!(
        kinds(&r, "unused_file"),
        ["src/hidden.ts", "src/page.mdx"],
        "{:?}",
        r.findings
    );
}

#[test]
fn fixes_leave_component_source_alone_but_can_remove_the_file() {
    let page = "<p>π</p>\n<script module>\n  export const unusedThing = 1;\n</script>\n";
    let f = Fixture::new(&[
        ("package.json", r#"{"main":"src/main.ts"}"#),
        (
            "src/main.ts",
            "import Page from './Page.svelte'; console.log(Page);",
        ),
        ("src/Page.svelte", page),
        ("src/Dead.svelte", page),
    ]);
    let project = discover::discover(f.path(), None, true).unwrap();
    let r = report::build(&project, &resolve::build(&project));
    let plan = fix::plan(&project, &r, false).unwrap();
    assert!(plan.actions.is_empty(), "{:?}", plan.actions);
    let plan = fix::plan(&project, &r, true).unwrap();
    let files: Vec<_> = plan.actions.iter().map(|a| a.file.as_str()).collect();
    assert_eq!(files, ["src/Dead.svelte"]);
}

#[test]
fn content_pages_use_the_components_they_import() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"dependencies":{"astro":"1","@astrojs/mdx":"1"}}"#,
        ),
        (
            "astro.config.mjs",
            "import mdx from '@astrojs/mdx'; export default { integrations: [mdx()] };",
        ),
        (
            "src/content/post.mdx",
            "---\ntitle: x\n---\nimport Chart from '../components/Chart.astro'\n\n```js\nimport './example'\n```\n\n<Chart />\n",
        ),
        (
            "src/pages/about.md",
            "---\nlayout: ../layouts/Base.astro\n---\nimport things from './nowhere' in prose\n",
        ),
        ("src/components/Chart.astro", "<p/>\n"),
        ("src/components/Dead.astro", "<p/>\n"),
        ("src/layouts/Base.astro", "<slot/>\n"),
    ]);
    let r = f.report();
    assert_eq!(
        names(&r),
        [("unused_file", "src/components/Dead.astro")],
        "{:?}",
        r.findings
    );
}

#[test]
fn markdown_is_ignored_without_a_framework_that_renders_it() {
    let f = Fixture::new(&[
        ("package.json", r#"{"main":"index.ts"}"#),
        ("index.ts", "console.log(1);"),
        ("notes.mdx", "import {{ from './gone'\n"),
        ("README.md", "<script setup>import './gone'</script>\n"),
    ]);
    let r = f.report();
    assert!(r.complete && names(&r).is_empty(), "{:?}", r.findings);
    assert_eq!(r.summary.files, 1);
}

#[test]
fn files_named_by_a_tool_config_are_used() {
    let f = Fixture::new(&[
        ("package.json", r#"{"dependencies":{"astro":"1"}}"#),
        (
            "astro.config.mjs",
            "export default { integrations: [docs({ components: { Header: './src/Header.astro' }, note: './src' })] };",
        ),
        ("src/Header.astro", "<p/>\n"),
        ("src/Footer.astro", "<p/>\n"),
        ("src/pages/index.astro", "<p/>\n"),
    ]);
    let r = f.report();
    assert_eq!(kinds(&r, "unused_file"), ["src/Footer.astro"]);
}

#[test]
fn stylesheets_use_the_packages_their_urls_name() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"dependencies":{"astro":"1","@fonts/a":"1","@fonts/b":"1","@fonts/c":"1"}}"#,
        ),
        (
            "src/pages/index.astro",
            "---\nimport '../a.css';\n---\n<style>@font-face { src: url(\"@fonts/b/b.woff2\") }</style>\n",
        ),
        (
            "src/a.css",
            "@font-face { src: url('@fonts/a/a.woff2') format('woff2') } p { background: url(https://x.test/@fonts/c) }",
        ),
    ]);
    assert_eq!(names(&f.report()), [("unused_dependency", "@fonts/c")]);
}

#[test]
fn ambient_declarations_are_used_and_other_declarations_need_an_import() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"src/main.ts","types":"index.d.ts"}"#,
        ),
        ("index.d.ts", "export { B } from './src/b';"),
        ("src/b.d.ts", "export type B = 1;\nexport type C = 1;"),
        (
            "src/main.ts",
            "import type { A } from './types'; const a: A = 1; console.log(a);",
        ),
        ("src/types.d.ts", "export type A = number;"),
        ("src/dead.d.ts", "export declare function dead(): void;"),
        ("src/env.d.ts", "/// <reference path=\"./more.d.ts\" />\n"),
        ("src/more.d.ts", "export {};\ndeclare global { var x: 1 }"),
        (
            "src/shims.d.ts",
            "declare module '*.vue' { export const view: unknown; }",
        ),
    ]);
    assert_eq!(names(&f.report()), [("unused_file", "src/dead.d.ts")]);
}

#[test]
fn framework_routes_are_entries() {
    for (package, entry, dead) in [
        ("astro", "src/pages/blog/[slug].astro", "src/Dead.astro"),
        ("astro", "src/content.config.ts", "src/config.ts"),
        ("astro", "src/middleware.ts", "src/lib/middleware.ts"),
        (
            "@sveltejs/kit",
            "src/routes/a/+page.svelte",
            "src/routes/a/Dead.svelte",
        ),
        ("@sveltejs/kit", "src/hooks.server.ts", "src/lib/hooks.ts"),
        ("@sveltejs/kit", "src/params/id.ts", "src/lib/id.ts"),
        ("nuxt", "pages/index.vue", "lib/Dead.vue"),
        ("nuxt", "app/pages/index.vue", "app/lib/Dead.vue"),
        ("nuxt", "app.vue", "Dead.vue"),
        ("nuxt", "components/Auto.vue", "lib/Dead.vue"),
    ] {
        let manifest = format!(r#"{{"dependencies":{{"{package}":"1"}}}}"#);
        let f = Fixture::new(&[
            ("package.json", manifest.as_str()),
            (entry, "\n"),
            (dead, "\n"),
        ]);
        let r = f.report();
        assert_eq!(names(&r), [("unused_file", dead)], "{package} {entry}");
    }
}

#[test]
fn wrangler_configs_supply_entries_and_use_wrangler() {
    for (config, text) in [
        (
            "wrangler.jsonc",
            "{\n// worker\n\"main\":\"./src/worker.ts\",\"env\":{\"staging\":{\"main\":\"src/staging.ts\"}},\n}",
        ),
        (
            "wrangler.json",
            "{\"main\":\"src/worker.ts\",\"env\":{\"staging\":{\"main\":\"src/staging.ts\"}}}",
        ),
        (
            "wrangler.toml",
            "main = \"src/worker.ts\"\n[env.staging]\nmain = \"src/staging.ts\"\n",
        ),
    ] {
        let f = Fixture::new(&[
            (
                "package.json",
                r#"{"devDependencies":{"wrangler":"1","other":"1"}}"#,
            ),
            (config, text),
            (
                "src/worker.ts",
                "import { DurableObject } from 'cloudflare:workers'; export class Room extends DurableObject {}",
            ),
            ("src/staging.ts", "export default {};"),
            ("src/dead.ts", "export default {};"),
        ]);
        let r = f.report();
        assert_eq!(
            names(&r),
            [
                ("unused_dev_dependency", "other"),
                ("unused_file", "src/dead.ts")
            ],
            "{config}: {:?}",
            r.findings
        );
        assert!(r.complete, "{:?}", r.diagnostics);
    }
}

#[test]
fn nested_wrangler_configs_belong_to_the_enclosing_package() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"index.ts","devDependencies":{"wrangler":"1","adapter":"1"}}"#,
        ),
        ("index.ts", "console.log(1);"),
        ("jobs/wrangler.jsonc", r#"{"main":"src/index.ts"}"#),
        ("jobs/src/index.ts", "export default {};"),
        ("jobs/src/dead.ts", "export default {};"),
        ("site/wrangler.toml", "main = \"adapter/server\"\n"),
    ]);
    let r = f.report();
    assert_eq!(names(&r), [("unused_file", "jobs/src/dead.ts")]);
}

#[test]
fn wrangler_is_reported_without_a_config_and_broken_configs_are_incomplete() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"index.ts","devDependencies":{"wrangler":"1"}}"#,
        ),
        ("index.ts", "console.log(1);"),
    ]);
    assert!(has(&f.report(), "unused_dev_dependency", "wrangler"));
    f.write("wrangler.json", "{");
    let r = f.report();
    assert!(!r.complete, "{:?}", r.diagnostics);
}

#[test]
fn platform_modules_are_provided_by_their_framework() {
    for (package, imports) in [
        (
            "astro",
            "import 'astro:content'; import { x } from 'virtual:icons';",
        ),
        (
            "@sveltejs/kit",
            "import '$app/stores'; import '$env/static/private'; import '$lib'; import '$lib/util';",
        ),
        (
            "nuxt",
            "import { ref } from '#imports'; import '#app'; import '#app/nuxt'; import '~/src/lib/util';",
        ),
        (
            "other",
            "import 'other'; import 'cloudflare:workers'; import 'bun:test'; import 'bun';",
        ),
    ] {
        let manifest = format!(r#"{{"main":"src/main.ts","dependencies":{{"{package}":"1"}}}}"#);
        let f = Fixture::new(&[
            ("package.json", manifest.as_str()),
            ("src/main.ts", imports),
            ("src/lib/index.ts", "import './util';"),
            ("src/lib/util.ts", "console.log(1);"),
        ]);
        let r = f.report();
        let found: Vec<_> = names(&r)
            .into_iter()
            .filter(|(kind, _)| *kind != "unused_file")
            .collect();
        assert!(found.is_empty(), "{package}: {:?}", r.findings);
    }
}

#[test]
fn framework_modules_are_unknown_without_the_framework() {
    let f = Fixture::new(&[
        ("package.json", r#"{"main":"src/main.ts"}"#),
        (
            "src/main.ts",
            "import 'astro:content'; import '$app/stores'; import '$lib/util'; import '#imports';",
        ),
        ("src/lib/util.ts", "console.log(1);"),
    ]);
    let r = f.report();
    assert_eq!(
        kinds(&r, "unlisted_dependency"),
        ["$app", "$lib", "astro:content"]
    );
    assert_eq!(kinds(&r, "unresolved"), ["#imports"]);
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"src/main.ts","dependencies":{"@sveltejs/kit":"1"}}"#,
        ),
        ("src/main.ts", "import '$app/stores'; import '$lib/gone';"),
    ]);
    assert_eq!(kinds(&f.report(), "unresolved"), ["$lib/gone"]);
}

#[test]
fn a_generated_framework_tsconfig_may_be_missing() {
    let f = Fixture::new(&[
        ("package.json", r#"{"dependencies":{"@sveltejs/kit":"1"}}"#),
        (
            "tsconfig.json",
            r#"{"extends":"./.svelte-kit/tsconfig.json"}"#,
        ),
        (
            "src/routes/+page.svelte",
            "<script>import { a } from '$lib/a'; console.log(a)</script>",
        ),
        ("src/lib/a.ts", "export const a = 1;"),
    ]);
    assert!(names(&f.report()).is_empty());
}

#[test]
fn type_packages_follow_the_package_they_describe() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"src/main.ts","dependencies":{"three":"1","@scope/lib":"1"},"devDependencies":{"@types/three":"1","@types/scope__lib":"1","@types/geojson":"1","@types/chrome":"1","@types/listed":"1","@types/lodash":"1","@types/node":"1"}}"#,
        ),
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"types":["listed"]}}"#,
        ),
        (
            "src/main.ts",
            "import 'three/addons'; import '@scope/lib'; import type { Point } from 'geojson'; chrome.runtime.id;",
        ),
    ]);
    let r = f.report();
    assert_eq!(
        names(&r),
        [
            ("unused_dev_dependency", "@types/lodash"),
            ("unused_dev_dependency", "@types/node"),
        ],
        "{:?}",
        r.findings
    );
}

#[test]
fn types_do_not_declare_a_runtime_import() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"src/main.ts","devDependencies":{"@types/lodash":"1"}}"#,
        ),
        ("src/main.ts", "import map from 'lodash'; map();"),
    ]);
    assert_eq!(names(&f.report()), [("unlisted_dependency", "lodash")]);
}

#[test]
fn node_types_are_used_by_builtins_globals_and_tsconfig() {
    for (source, tsconfig, used) in [
        ("import 'node:sqlite';", "{}", true),
        ("import { readFile } from 'fs/promises';", "{}", true),
        ("console.log(process.env.X);", "{}", true),
        ("let t: NodeJS.Timeout;", "{}", true),
        (
            "console.log(1);",
            r#"{"compilerOptions":{"types":["node"]}}"#,
            true,
        ),
        (
            "/// <reference types=\"node\" />\nconsole.log(1);",
            "{}",
            true,
        ),
        (
            "console.log(1);",
            r#"{"compilerOptions":{"lib":["ES2022"]}}"#,
            true,
        ),
        (
            "console.log(1);",
            r#"{"compilerOptions":{"lib":["ES2022","DOM"]}}"#,
            false,
        ),
        ("console.log(1);", "{}", false),
    ] {
        let f = Fixture::new(&[
            (
                "package.json",
                r#"{"main":"src/main.ts","devDependencies":{"@types/node":"1"}}"#,
            ),
            ("tsconfig.json", tsconfig),
            ("src/main.ts", source),
        ]);
        let r = f.report();
        assert_eq!(names(&r).is_empty(), used, "{source} {tsconfig}");
    }
}

#[test]
fn system_commands_are_not_unlisted_binaries() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"main":"index.ts","scripts":{
                "a":"bash x.sh && rm -rf y | sh; mkdir z && cp a b && git status && curl u && docker ps",
                "b":"go build && cargo build && python3 x.py && bun test && make all",
                "c":"NODE_ENV=production eslint . && ./scripts/run.sh",
                "d":"rollup -c"
            },"devDependencies":{"bun":"1"}}"#,
        ),
        ("index.ts", "console.log(1);"),
    ]);
    let r = f.report();
    assert_eq!(
        names(&r),
        [("unlisted_binary", "eslint"), ("unlisted_binary", "rollup")],
        "{:?}",
        r.findings
    );
}

#[test]
fn components_in_packages_outside_the_workspace_are_not_judged() {
    let files = |root: &'static str| {
        Fixture::new(&[
            ("package.json", root),
            ("src/index.ts", "console.log(1);"),
            (
                "site/package.json",
                r#"{"name":"site","dependencies":{"astro":"*","font":"*"}}"#,
            ),
            (
                "site/src/pages/index.astro",
                "---\nimport 'font';\nimport { a } from '../a';\n---\n{a}",
            ),
            ("site/src/a.ts", "export const a = 1;"),
            ("site/src/Idle.astro", "<p>idle</p>"),
        ])
    };
    let outside = files(r#"{"name":"root"}"#).report();
    assert!(outside.findings.is_empty(), "{:?}", outside.findings);
    // Inside the workspace the framework is known, so unused components can be found.
    let inside = files(r#"{"name":"root","workspaces":["site"]}"#).report();
    let found: Vec<_> = inside.findings.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(found, ["site/src/Idle.astro"], "{:?}", inside.findings);
}
