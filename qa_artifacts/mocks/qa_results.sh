#!/bin/bash
# Result ledger helper: qa_results.sh add <test-id> <pass|fail> <note>
# qa_results.sh scan-applog   (fails on panics/GTK criticals/secret leaks)
REPO=/tmp/my-project/slackmem
SANDBOX=$REPO/qa_artifacts/sandbox
RESULTS=$SANDBOX/results.tsv
touch "$RESULTS"

case "${1:-}" in
add)
  printf '%s\t%s\t%s\n' "$2" "$3" "${4:-}" >> "$RESULTS"
  echo "RESULT $2 $3 ${4:-}"
  ;;
scan-applog)
  LOG=$SANDBOX/app.log
  STATUS=pass; NOTE=""
  if grep -qi "panicked at" "$LOG"; then STATUS=fail; NOTE="$NOTE panic";
  fi
  if grep -q "GTK-CRITICAL" "$LOG" || grep -q "Gtk-CRITICAL" "$LOG"; then
    STATUS=fail; NOTE="$NOTE gtk-critical"
  fi
  for secret in "xoxc-" "xoxd-"; do
    if grep -q "$secret" "$LOG"; then STATUS=fail; NOTE="$NOTE leak:$secret"; fi
  done
  qa_results.sh add "applog-scan" "$STATUS" "secrets/panics/criticals:${NOTE:-clean}"
  ;;
esac
