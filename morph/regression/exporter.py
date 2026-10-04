"""CI Invariant Exporter: generate standalone pytest suites from regressions."""

from __future__ import annotations

import re
from pathlib import Path

from morph.regression.artifact import load_regression
from morph.schema.regression import RegressionArtifact


def _safe_identifier(name: str) -> str:
    return re.sub(r"[^a-zA-Z0-9_]", "_", name).lower()


def export_ci_test(
    regression: RegressionArtifact | Path | str,
    output_path: Path | str = "test_morph_invariant.py",
) -> Path:
    """Generate a standalone pytest file that verifies an environment regression invariant."""
    if isinstance(regression, (str, Path)):
        artifact = load_regression(regression)
    else:
        artifact = regression

    out = Path(output_path)
    safe_name = _safe_identifier(artifact.regression_id)
    is_dir = isinstance(regression, (str, Path)) and Path(regression).is_dir()
    target_ref = str(Path(regression).resolve()) if is_dir else artifact.regression_id

    # The docstring is a raw string (r"""...""") because artifact.command
    # routinely contains an unescaped Windows path (e.g. "C:\Users\...\python.exe").
    # A plain (non-raw) triple-quoted string would have Python's tokenizer
    # treat "\U" in "\Users" as the start of a \UXXXXXXXX unicode escape,
    # making the generated file fail to even compile.
    code = f'''r"""Morph Invariant CI Test.

Generated automatically by Morph Flight Recorder.
Verifies that the application survives environment constraints:
- Regression ID: {artifact.regression_id}
- Target Command: {artifact.command}
- Max Allowed Failure Rate: {artifact.expected_max_failure_rate:.1%}
- Created: {artifact.created_at}
"""

from pathlib import Path

from morph.regression.replay import replay_regression

BUNDLE = {target_ref!r}


def _bundle():
    """The bundle beside this file (or under any parent), so the cwd does not matter."""
    for folder in Path(__file__).resolve().parents:
        candidate = folder / ".morph" / "regressions" / BUNDLE
        if candidate.is_dir():
            return candidate
    return BUNDLE


def test_morph_{safe_name}_environment_invariant():
    """Verify application complies with the recorded regression threshold."""
    result = replay_regression(
        _bundle(),
        trials=1,
    )
    assert result.matches_expected, (
        f"Morph invariant violation on {artifact.regression_id!r}: "
        f"failure rate {{result.failure_rate:.1%}} exceeds max allowed "
        f"{artifact.expected_max_failure_rate:.1%}. Summary: {{result.summary}}"
    )
'''
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(code, encoding="utf-8")
    return out
