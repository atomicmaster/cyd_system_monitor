# SPDX-License-Identifier: GPL-3.0-only
"""`./dev check all` must fail when any step of any lane fails, not only the last."""
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[3]
# Windows cannot start a shell script by itself, and a bare `bash` there may be
# WSL's (System32 is searched before PATH), so name the one on PATH in full.
BASH = shutil.which('bash')
LANES = ('firmware', 'simulator', 'host', 'macos', 'protocol')
# all.sh leaves out the macOS lane on Windows.
SKIPPED = ('macos',) if sys.platform in ('win32', 'cygwin', 'msys') else ()
RUN = tuple(lane for lane in LANES if lane not in SKIPPED)


def check_all(failing: str | None) -> subprocess.CompletedProcess:
    """Runs the real dev, all.sh and common.sh over stub lanes; `failing`'s first step fails."""
    with tempfile.TemporaryDirectory() as tmp:
        tools = Path(tmp) / 'tools' / 'dev'
        tools.mkdir(parents=True)
        shutil.copy(root / 'dev', tmp)
        for name in ('all.sh', 'common.sh'):
            shutil.copy(root / 'tools' / 'dev' / name, tools)
        for lane in LANES:
            step = 'false' if lane == failing else 'true'
            (tools / f'{lane}.sh').write_text(f'check() {{\n  {step}\n  echo "{lane} finished"\n}}\n', newline='\n')
        env = {k: v for k, v in os.environ.items() if k != 'CYD_IN_ALL'}
        return subprocess.run([BASH, (Path(tmp) / 'dev').as_posix(), 'check', 'all'], capture_output=True, text=True, env=env)


clean = check_all(None)
assert clean.returncode == 0, clean.stderr
for lane in RUN:
    assert f'{lane} finished' in clean.stdout, f'{lane} did not run'
for lane in SKIPPED:
    assert f'check {lane}: skipped on Windows' in clean.stdout, clean.stdout
    assert f'{lane} finished' not in clean.stdout, f'{lane} ran although skipped'
for lane in RUN:
    result = check_all(lane)
    assert result.returncode != 0, f'check all passed although {lane} failed'
    assert f'!!! check {lane} failed' in result.stderr, result.stderr
    assert f'{lane} finished' not in result.stdout, f'{lane} went on after its failed step'
    for other in RUN:  # one broken lane does not hide the others
        assert other == lane or f'{other} finished' in result.stdout, f'{other} did not run'
print('check all test passed')
