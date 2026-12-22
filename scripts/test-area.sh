#!/bin/sh
# Runs the integration suites of one area of rust-anything, in one cargo invocation.
#   scripts/test-area.sh                 lists the areas
#   scripts/test-area.sh gate            runs built_from, confidence, held_out, selftest, end_state and known_failures
#   scripts/test-area.sh bridge python   passes what follows the area to cargo test as a filter
# Every file in tests/ belongs to at least one area (tests/skill.rs checks it).
set -eu

cd "$(dirname "$0")/.."

areas='
analyze: audit2_effects analyze analyze_sarif crate_table silent_skips state_through_calls unobserved_effects untyped_js_types overloads risks_doc report
bridge: loop end_state pyo3_name overloads error_resolution security_regressions types_doc untyped_js_types error_classes_jvm_php_ruby_cs export_gaps
record: recording record_cwd record_timeout recording_races error_messages post_call_state float_files sandbox explore personal_data reach
diff: loop ts_ignore diff_before_build diff_missing_folder missing_crate float_files error_messages
gate: built_from canary ask_again confidence one_status held_out selftest end_state known_failures gate_junit guard equiv bench_sealed
fuzz: fuzz explore held_out
switch: switch audit package card report
app: app shadow_replay app_capture app_fresh app_stale http effects mime library app_error_text app_recording app_dumped app_handoff app_gate
obligations: obligations* waiver_code
cli: cli_help go_contract json_output delivery doctor rules spec port_map profile profile_hotpath projects tools profile_nesting non_utf8_args
docs: skill plugin cli_help tools types_doc risks_doc printers_doc rust_guide
native: native android_device
ts: untyped_js_types ts_ignore obligations_ts obligations_ts_leaks js_compat js_error_classes
python: audit2_python pyo3_name obligations_python obligations_python_entries obligations_python_leaks
go: go_structs audit2_go_c go_internal_packages go_maps go_mod_directives go_module_paths go_record_cgo loop go_shadow go_unsigned go_names
java: java_exports audit2_effects java_lone_surrogate java_package_declaration java_replay overloads
kotlin: audit2_effects overloads android_device
csharp: error_resolution overloads
ruby: ruby_recording ruby_unsigned
c: c_pointers c_structs c_self c_hidden
php: php_record_autoload error_resolution
powershell: powershell
swift: swift
'

if [ $# -eq 0 ]; then
  echo "usage: scripts/test-area.sh <area> [cargo test filter...]"
  echo "tests/loop.rs covers every language: add a filter (scripts/test-area.sh bridge python)."
  echo "$areas" | sed '/^$/d; s/^/  /'
  exit 0
fi

area=$1
shift
line=$(echo "$areas" | grep "^$area: " || true)
if [ -z "$line" ]; then
  echo "error: no area named '$area'; run scripts/test-area.sh to list them" >&2
  exit 2
fi

suites=""
for name in ${line#*: }; do
  case $name in
    *'*')
      for file in tests/$name.rs; do
        suites="$suites --test $(basename "$file" .rs)"
      done
      ;;
    *) suites="$suites --test $name" ;;
  esac
done

echo "cargo test$suites $*"
# shellcheck disable=SC2086
exec cargo test $suites "$@"
