#!/usr/bin/env bash
# Offline fixture: active provider = custom_openai at 127.0.0.1:8080
# (nothing listens there) so Ask shows the actionable offline banner.
python3 - <<'PY'
import re
p = "/tmp/my-project/slackmem/qa_artifacts/sandbox/config/slackmem/config.toml"
s = open(p).read()
s = re.sub(r'active_preset = "[^"]*"', 'active_preset = "custom_openai"', s)
open(p, "w").write(s)
print("preboot: active_preset=custom_openai (offline)")
PY
