#!/usr/bin/env bash
# Extraction fixture: active provider = unsloth (seeded key) and the
# casual-chatter filter OFF — the fixture thread has one human poster,
# and is_settled() requires MIN_HUMANS=2 (QA finding), so the filter
# would skip the only thread and no cards would ever be extracted.
python3 - <<'PY'
import re
p = "/tmp/my-project/slackmem/qa_artifacts/sandbox/config/slackmem/config.toml"
s = open(p).read()
s = re.sub(r'active_preset = "[^"]*"', 'active_preset = "unsloth_studio"', s)
s = re.sub(r'casual_chatter_filter = \w+', 'casual_chatter_filter = false', s)
open(p, "w").write(s)
print("preboot: unsloth active, chatter filter off")
PY
