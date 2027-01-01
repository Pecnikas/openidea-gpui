#!/usr/bin/env python3
"""Moves the integration tests of ide-gpui and ide-host into one test binary for each area.

usage: merge_tests.py <repository> [ide-gpui | ide-host] [--dry-run]

tests/<name>.rs becomes the module tests/<area>/<name>.rs of the binary tests/<area>/main.rs. Run it again after a
merge of the base branch: files that are in an area already stay there. A file without an area is an error.
"""
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

AREAS = {
    "ide-gpui": {
        "editing": """bulb codeaction completion cmdform copy_reference decor delimited edit edit_preview editor_actions
            editormenu export_html fixes format hiddenkeys imagediff inb_fixes indent inlay inline intentions javamove
            langactions lens linked_formats macros modes ontype pullup quickdoc rainbow readonly_typing rearrange
            refactor rename semantic showdoc smart_keys smartkeys snippet templates typing vim viewopts""",
        "navigation": """external_libraries newproject trust localhistory filetypes trash assembly bookmarks chooser_e2e doclinks everywhere file_links find findfiles hierarchy hover
            inspect lane layout nav occlude problems runanything structural structure tabs splits todo toolheader treeui""",
        "window": """closed_window_frame everything external_tools gfx keymap_contexts
            locale_dialogs look memory menukeys menus platform_cases quicklists quit races
            recovery reqsync save_clean settings_keymap settings_pages settings_servers settings_sync
            settings_warning settings_watch settings_window statusbar tbdialog titlebar toolprompt ui
            windowing windows windows_console workbench askpass""",
        "vcs": """blame branchcompare clone commit diff2 difftext dircompare git git_log git_remotes github
            github_actions github_pulls gitlab patch rebaseplan restricted_diff submodules svn worktrees""",
        "debugger": "debug debug_rerun go_target_debug gradle_debug_e2e cpp swift unity xcode_e2e xcode_mac xcode_mac_e2e",
        "tools": """coverage coverage_e2e docker_menu docker_ops compose deploy profiler remote remote_host run services
            ssh_session term gototest logcat android_run android_preview lspconsole notebook http_client endpoints
            database database_servers csv_preview""",
        "jvm": """bytecode_e2e cucumber depanalyzer_e2e gradle_assists_e2e gradle_gutter gradle_init_scripts
            gradle_isolated gradle_jdk gradle_reload gradle_super_e2e gradle_window_e2e intel java_insight javadlg
            jooq jshell kmp kmp_actuals koin kotest_e2e kotlin_dsl kotlin_file kotlin_fill kotlin_json_data_class
            kotlin_native kotlin_real kotlin_replace ktlint ktor detekt maven_window sbt_window xml_java""",
        "lang": """cargo_versions cargo_window django docsync_host dotnet eslint flutter go_add go_json_struct go_lint
            go_vet gomod_e2e gopls_docs gopls_generate gopls_install gopls_save importpaste importpaste_gopls
            inspect_e2e introduce_e2e javascript json_structs lang new_crate npm_scripts npm_versions
            npm_versions_run php pydantic_fields python python_inspections ruby rust_cargo_e2e rust_colours
            rust_completion rust_console rust_expand rust_generate rust_idle_save rust_linter rust_macros
            rust_single_file rust_sql sass tsc_e2e tsclient typescript vtsls_e2e yaml_schemas""",
        "agents": "agent agent_cli agent_review mcp plugin_completion plugin_providers plugin_window plugins",
    },
    "ide-host": {
        "agents": """agent_approvals agent_automations agent_env_secrets agent_mcp agent_model_refresh agent_review mcp
            mcp_formats mcp_secrets""",
        "plugins": """plugin_agent_limits plugin_apis plugin_clipboard plugin_code_semantics plugin_commit
            plugin_completion_list plugin_completion_resolve plugin_data_tools plugin_database_open
            plugin_dependencies plugin_diagnostics plugin_hover plugin_indexing plugin_inlay_hints
            plugin_inline_completion plugin_install_set plugin_language_features plugin_merge_editor plugin_net_start
            plugin_problems_changed plugin_project_structure plugin_project_view plugin_refactoring
            plugin_remote_events plugin_remote_fonts plugin_rename plugin_rename_policy plugin_revision_comparison
            plugin_run_anything plugin_run_output plugin_run_refresh plugin_script_libraries plugin_semantic_tokens
            plugin_server_commands plugin_symbols plugin_syntax_decorations plugin_timers plugin_view_badge
            plugin_watch_paths plugin_window_focus plugin_workbench plugins""",
        "vcs": """ij_svn_roots svn trust_git_binary trust_vcs_sweep vcs_backends vcs_blame_watch vcs_delete_added
            vcs_documents vcs_encoding vcs_flow vcs_mailmap_watch vcs_move vcs_roots vcs_shelf_roots
            vcs_watcher_moved_repository vcs_worktrees""",
        "jvm": """added_jdk_gradle android_env_overhead android_problems debug_jvm_memory_ipc gradle_linkage
            gradle_toolchain_e2e groovy_excluded_classpath java_analyzer_encoding java_analyzer_exclusions java_build
            java_to_kotlin jdtls_excluded_checkout kotlin_refactor kotlin_ts_client maven_external pom_encoding
            sbt_linkage""",
        "lang": """binary_args cpp_build_e2e csharpier formats go_modules go_signature go_vet ilspy inline_e2e
            linked_formats mixed_usages_e2e nav_inheritance nav_string_keys properties pydantic_fields pytest_fixtures
            python_move python_signature python_signature_ops roslyn_doc_comment roslyn_editorconfig roslyn_hints
            roslyn_metadata_as_source roslyn_project_references swift_e2e syntax_functions unity web_content_refs
            workspace_framework_modes xcode_setup yaml_e2e yaml_local""",
        "remote": """container_php_real container_python_real deployment_external docker_run_targets
            docker_run_targets_real network_images proxy remote_daemon remote_env remote_link remote_plugins rpc
            server_interrupt ssh_terminal""",
        "project": """attached_excludes close_project crlf_targets data_dirs db_consoles db_lazy directory_sync direnv
            distribution external_log folder_moved light_edit open_project outer_ignore outer_ignore_random
            replace_all replace_stale run_configs search_encoding settings_folder_events settings_sync spell_check
            spell_dictionary terminal_activation terminal_images terminal_sdks trust windows_host workspace_edits
            workspaces""",
        # Started by name from e2e.yml with real language servers; they stay binaries of their own.
        None: "language_smoke project_smoke",
    },
}

# The folders of ide-gpui/src that a binary tests, written to tests/areas.txt for the selection of tests by what a
# change touches. Every folder is in one line.
SOURCES = {
    "editing": "edit code",
    "navigation": "navigate project",
    "window": "app ui shell config",
    "vcs": "vcs",
    "debugger": "debugger",
    "tools": "exec testing terminal database http infra",
    "agents": "ai plugins",
    "jvm": "lang/jvm",
    "lang": "lang",
}

# Tests that start their own binary again and name a test in it: the name has the module in front now.
REEXEC = {
    ("ide-gpui", "quit"): ['"--exact", "fake_daemon_sleeps"'],
    ("ide-gpui", "recovery"): ['"holder_process", "--exact"'],
    ("ide-gpui", "remote"): ["--exact relay "],
    ("ide-gpui", "xcode_mac"): ['.args([name, "--exact"'],
    ("ide-gpui", "rust_cargo_e2e"): ['"--exact", "cargo_form_and_nextest_runs_of_the_rust_fixture"'],
}


def main():
    repo, dry = Path(sys.argv[1]).resolve(), "--dry-run" in sys.argv
    only = [a for a in sys.argv[2:] if a in AREAS]
    problems, moves = [], {}
    for crate, areas in AREAS.items():
        if only and crate not in only:
            continue
        tests = repo / "crates" / crate / "tests"
        area_of = {}
        for area, names in areas.items():
            for name in names.split():
                if name in area_of:
                    problems.append(f"{crate}: {name} is in two areas")
                area_of[name] = area
        here = {p.stem for p in tests.glob("*.rs")}
        for name in sorted(here - set(area_of)):
            problems.append(f"{crate}: {name} has no area")
        for name, area in area_of.items():
            if name not in here and not (area and (tests / area / f"{name}.rs").exists()):
                problems.append(f"{crate}: {name} does not exist")
        for name in sorted(here & set(area_of)):
            if area_of[name]:
                moves.setdefault((crate, area_of[name]), []).append(name)
    for (crate, area), names in moves.items():
        tests = repo / "crates" / crate / "tests"
        lines = sum(len((tests / f"{n}.rs").read_text().splitlines()) for n in names)
        print(f"{crate:9} {area:10} {len(names):3} files {lines:6} lines")
    if problems:
        sys.exit("\n".join(problems))
    if dry:
        return
    assert set(SOURCES) == {a for a in AREAS["ide-gpui"] if a}
    if not only or "ide-gpui" in only:
        (repo / "crates/ide-gpui/tests/areas.txt").write_text(
            "# <test binary> <folders of src/ it tests>. A folder inside another one's belongs to the longer path.\n"
            + "".join(f"{area} {folders}\n" for area, folders in SOURCES.items())
        )
    for (crate, area), names in moves.items():
        tests = repo / "crates" / crate / "tests"
        (tests / area).mkdir(exist_ok=True)
        for name in names:
            move(repo, tests, crate, area, name)
        modules = sorted(p.stem for p in (tests / area).glob("*.rs") if p.stem != "main")
        common = '#[path = "../common/mod.rs"]\nmod common;\n\n' if (tests / "common/mod.rs").exists() else ""
        (tests / area / "main.rs").write_text(common + "".join(f"mod {m};\n" for m in modules))
    lists(repo, {(crate, name): area for (crate, area), names in moves.items() for name in names})


def lists(repo, area_of):
    """Names the moved tests anew where a file lists them: `<crate> <target> <test>` and `<crate>:<target> <test>`."""
    files = [*(repo / "testenv/suites").glob("*.tests"), repo / "testenv/suites/not-run.txt"]
    for path in [*files, repo / ".github/linux-test-skips.txt"]:
        lines = []
        for line in path.read_text().splitlines():
            m = re.match(r"([a-z-]+)([ :])(\w+) (\S+)(.*)", line)
            if m and (area := area_of.get((m[1], m[3]))):
                line = f"{m[1]}{m[2]}{area} {m[3]}::{m[4]}{m[5]}"
            lines.append(line)
        path.write_text("\n".join(lines) + "\n")
    run = repo / "testenv/run.sh"
    text, old = run.read_text(), """test = $3 == "*" ? "all()" : "test(/(^|::)" $3 "$/)\""""
    if old in text:
        new = old.replace(': "test(/(^', ': sub(/::\\*$/, "::", $3) ? "test(/^" $3 "/)" : "test(/(^')
        text = text.replace(old, new).replace(
            "the test * stands for all tests of the target;",
            "the test * stands for all tests of the target, <module>::* for those of a module;",
        )
        run.write_text(text)


def move(repo, tests, crate, area, name):
    old, new = tests / f"{name}.rs", tests / area / f"{name}.rs"
    subprocess.run(["git", "-C", repo, "mv", old, new], check=True)
    text = old_text = new.read_text()
    text = re.sub(r"^(#\[[^\n]*\]\n)*mod common;$", "use crate::common;", text, flags=re.M)
    if not re.search(r"(?<!crate::)\bcommon\b", text.replace("use crate::common;", "")):
        text = re.sub(r"^use crate::common;\n\n?", "", text, flags=re.M)
    # A folder of modules that only this file has goes along; common/ stays where it is.
    for folder in set(re.findall(r'#\[path = "([^"/]+)/[^"]+"\]', text)) - {"common"}:
        if (tests / folder).is_dir() and not (tests / folder / "main.rs").exists():
            subprocess.run(["git", "-C", repo, "mv", tests / folder, tests / area / folder], check=True)
            # The file above them was the root of the crate.
            for module in (tests / area / folder).glob("*.rs"):
                source = module.read_text()
                module.write_text(re.sub(r"\bcrate::(?!common\b)", "super::", source))
    # Paths of source files are relative to the file they stand in.
    def deeper(m):
        target = m[2]
        if (tests / area / target).exists():
            return m[0]
        if not (tests / target).exists():
            sys.exit(f"{new}: {target} does not exist")
        return f"{m[1]}../{target}{m[3]}"
    text = re.sub(r'(#\[path = ")([^"]+)(")', deeper, text)
    text = re.sub(r'(include(?:_str|_bytes)?!\(\s*")([^"]+)(")', deeper, text)
    for known in REEXEC.get((crate, name), []):
        if known not in text:
            sys.exit(f"{new}: {known} not found")
        text = text.replace(known, renamed(known, name))
    if text != old_text:
        new.write_text(text)



def renamed(known, module):
    """The same arguments with `module` in front of the test's name."""
    if known.startswith("--exact "):
        return known.replace("--exact ", f"--exact {module}::")
    if "[name," in known:
        return known.replace("[name,", f'[&*format!("{module}::{{name}}"),')
    test = next(w for w in re.findall(r'"([^"]+)"', known) if w != "--exact")
    return known.replace(f'"{test}"', f'"{module}::{test}"')


main()
