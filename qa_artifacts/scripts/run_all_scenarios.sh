#!/bin/bash
# E2E batch: sequential scenarios, each with a fresh sandbox, screenshot
# evidence, and inline verification. One invocation = the whole virtual
# QA campaign. Progress lands in e2e_batch_summary.tsv after EACH scenario
# so partial batches remain auditable.
set -u
REPO=/tmp/my-project/slackmem
cd "$REPO" || exit 1
source /home/z/my-project/scripts/slackmem_env.sh
SCN=qa_artifacts/scenarios
LOGS=/tmp/e2e_logs; rm -rf $LOGS; mkdir -p $LOGS
SUMMARY=$REPO/qa_artifacts/e2e_batch_summary.tsv
echo -e "scenario\trc\tpass\tfail\tshot_ok\tluma\tnote" > $SUMMARY

SCENARIOS="${@:-s01_first_launch s02_ollama s03_lmstudio s04_unsloth s05_options s06_slack_sync s08_storage s09_search s17_18_inbox s19_timelines}"

# Stage guard: the sandbox recycle wipes /tmp — the app boots from
# /tmp/qa_stage (in_session.sh), and a v7 turn burned three full batches
# booting a nonexistent binary (0-byte logs, "missing" rows). Restage
# from dist/ whenever the stage is missing or stale.
if [[ ! -x /tmp/qa_stage/usr/bin/slackmem ]] \
   || ! cmp -s /tmp/qa_stage/usr/bin/slackmem "$REPO/target/release/slackmem"; then
    echo "STAGE-STALE: restoring /tmp/qa_stage from dist deb"
    rm -rf /tmp/qa_stage && mkdir -p /tmp/qa_stage
    dpkg -x "$REPO/dist/slackmem_1.0.0-1_amd64.deb" /tmp/qa_stage
fi

for S in $SCENARIOS; do
  echo "=== BATCH $S $(date -u +%T)"
  : > qa_artifacts/sandbox/results.tsv
  rm -rf qa_artifacts/sandbox/shots   # only the current scenario's shots matter
  # 720s + line-buffered stdout: the 480s default cut healthy-but-slower
  # runs and SIGKILL then lost the block-buffered log (v7: s17 "missing"
  # rows with an empty 44-byte log). stdbuf keeps partial output visible.
  timeout 720 stdbuf -oL -eL bash qa_artifacts/mocks/run_scenario.sh $SCN/$S.sh --fresh \
      > $LOGS/$S.log 2>&1
  RC=$?
  [[ $RC -eq 124 ]] && echo "TIMEOUT-KILLED $S (720s)"
  PASS=$(grep -cE "RESULT .* pass" $LOGS/$S.log 2>/dev/null || echo 0)
  FAIL=$(grep -cE "RESULT .* fail" $LOGS/$S.log 2>/dev/null || echo 0)
  SHOT=""; LUMA=""; NOTE=""
  F=qa_artifacts/sandbox/shots/$S.png
  if [[ -s "$F" ]]; then
      SZ=$(stat -c %s "$F")
      LUMA=$(/home/z/.venv/bin/python3 - "$F" <<'PY'
import subprocess,sys
r=subprocess.run(["convert-im7.q16",sys.argv[1],"-colorspace","gray","-format","%[fx:mean]","info:"],capture_output=True,text=True)
print(r.stdout.strip() or "ERR")
PY
)
      DIMS=$(identify-im7.q16 -format "%wx%h" "$F" 2>/dev/null || echo "?")
      if [[ "$SZ" -gt 5000 && "${LUMA:-0}" != "ERR" ]] && /home/z/.venv/bin/python3 -c "exit(0 if float('$LUMA')>0.02 else 1)" 2>/dev/null; then
          SHOT=ok; NOTE="size=$SZ dims=$DIMS"
      else
          SHOT=black_or_small; NOTE="size=$SZ luma=$LUMA dims=$DIMS"
      fi
      cp "$F" /home/z/my-project/download/screenshots/$S.png 2>/dev/null
  else
      SHOT=missing; NOTE="no screenshot file"
  fi
  # applog hygiene: panics / GTK criticals / secret leaks
  if grep -qE "panicked|CRITICAL|SECRET|xoxb-[a-z0-9-]{10,}" qa_artifacts/sandbox/app.log 2>/dev/null; then
      NOTE="$NOTE APPLOG-DIRTY"; else NOTE="$NOTE applog-clean"; fi
  echo -e "$S\t$RC\t$PASS\t$FAIL\t$SHOT\t$LUMA\t$NOTE" >> $SUMMARY
  cat $SUMMARY | tail -1
done
echo "BATCH-DONE $(date -u +%T)"
column -t -s$'\t' $SUMMARY 2>/dev/null || cat $SUMMARY
