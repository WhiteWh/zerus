"""Exact reviewed test-only focus-wait projection; never advances the physical or probe baseline."""
import hashlib
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = "mobile/android/app/src/androidTest/java/app/zerus/mobile/ApprovalChoicesSmokeInstrumentation.kt"
PROBE = "mobile/android/app/src/main/java/app/zerus/mobile/QuestionUiProbe.kt"
PATCH = ROOT / "tests/fixtures/android-early-review-focus-wait.patch"
PATCH_SHA = "36aba7369aff6650774184d1283ed80f47af9d32aa79ea836f76fc81475720d4"
DISCLOSURE_PATCH = ROOT / "tests/fixtures/android-disclosure-reveal-binding.patch"
DISCLOSURE_PATCH_SHA = "836ba867003270d90d3d1a7b21cc6ae4e08d41187ad1cbcda4e8b5ed6a732655"
CONFIRMATION_ORDER_PATCH = ROOT / "tests/fixtures/android-confirmation-observation-order.patch"
CONFIRMATION_ORDER_PATCH_SHA = "f0176b24763d88bce6cd6c0b8f334278e29974705c9a059a985c12228f2feaef"
SCROLL_IDLE_PATCH = ROOT / "tests/fixtures/android-disclosure-scroll-idle.patch"
SCROLL_IDLE_PATCH_SHA = "5cbcf83a20a2d5388436402b4ecf47841fa21b34381ff0d7ef132e8212e03992"
LABEL_WAIT_PATCH = ROOT / "tests/fixtures/android-early-send-label-wait.patch"
LABEL_WAIT_PATCH_SHA = "b31c8adb266cc6587527a5b05b812de3b5c63ff7a1e3a6889435250405fb5047"
BASELINES = {
    FIXTURE: "73cee450f08e33c007ad6f3188a6a69135674e2503f80ea48582ba8aa394a9f7",
    PROBE: "beb6a3caf6ae07ca3a062f4f30286aad3b19b71427eed7c9e8d662f7d5ae85be",
}


def reverse_label_wait(source):
    """Reverse only the reviewed label retry; keep every historical UI oracle."""
    raw = LABEL_WAIT_PATCH.read_bytes()
    if hashlib.sha256(raw).hexdigest() != LABEL_WAIT_PATCH_SHA:
        raise AssertionError("reviewed label-wait patch changed")
    sections = raw.decode().split("diff --git ")
    if sections[0] or len(sections) != 2:
        raise AssertionError("unexpected label-wait patch sections")
    header, body = sections[1].split("\n", 1)
    if header != "a/" + FIXTURE + " b/" + FIXTURE:
        raise AssertionError("unexpected label-wait patch path")
    hunks = re.split(r"(?m)^@@[^\n]*\n", body)[1:]
    if len(hunks) != 1:
        raise AssertionError("unexpected label-wait patch hunks")
    lines = hunks[0].splitlines(keepends=True)
    if not lines or any(line[:1] not in (" ", "+", "-") for line in lines):
        raise AssertionError("unsupported label-wait patch hunk")
    old = "".join(line[1:] for line in lines if line[0] in " -")
    new = "".join(line[1:] for line in lines if line[0] in " +")
    if not old or not new or old == new or source.count(new) != 1:
        raise AssertionError("label-wait postimage missing, changed or duplicated")
    return source.replace(new, old, 1)


def reverse_scroll_idle(source):
    """Reverse later label retry, then pre-tap idle; retain every physical tap and oracle."""
    source = reverse_label_wait(source)
    raw = SCROLL_IDLE_PATCH.read_bytes()
    if hashlib.sha256(raw).hexdigest() != SCROLL_IDLE_PATCH_SHA:
        raise AssertionError("reviewed scroll-idle patch changed")
    sections = raw.decode().split("diff --git ")
    if sections[0] or len(sections) != 2:
        raise AssertionError("unexpected scroll-idle patch sections")
    header, body = sections[1].split("\n", 1)
    if header != "a/" + FIXTURE + " b/" + FIXTURE:
        raise AssertionError("unexpected scroll-idle patch path")
    hunks = re.split(r"(?m)^@@[^\n]*\n", body)[1:]
    if not hunks:
        raise AssertionError("missing scroll-idle patch hunks")
    for hunk in hunks:
        lines = hunk.splitlines(keepends=True)
        if not lines or any(line[:1] not in (" ", "+", "-") for line in lines):
            raise AssertionError("unsupported scroll-idle patch hunk")
        old = "".join(line[1:] for line in lines if line[0] in " -")
        new = "".join(line[1:] for line in lines if line[0] in " +")
        if not old or not new or old == new or source.count(new) != 1:
            raise AssertionError("scroll-idle postimage missing, changed or duplicated")
        source = source.replace(new, old, 1)
    return source


def reverse_confirmation_order(source):
    """Reverse only the later sealed observation permutation, retaining every oracle."""
    raw = CONFIRMATION_ORDER_PATCH.read_bytes()
    if hashlib.sha256(raw).hexdigest() != CONFIRMATION_ORDER_PATCH_SHA:
        raise AssertionError("reviewed confirmation-order patch changed")
    sections = raw.decode().split("diff --git ")
    if sections[0] or len(sections) != 2:
        raise AssertionError("unexpected confirmation-order patch sections")
    header, body = sections[1].split("\n", 1)
    if header != "a/" + FIXTURE + " b/" + FIXTURE:
        raise AssertionError("unexpected confirmation-order patch path")
    hunks = re.split(r"(?m)^@@[^\n]*\n", body)[1:]
    if not hunks:
        raise AssertionError("missing confirmation-order patch hunks")
    for hunk in hunks:
        lines = hunk.splitlines(keepends=True)
        if not lines or any(line[:1] not in (" ", "+", "-") for line in lines):
            raise AssertionError("unsupported confirmation-order patch hunk")
        old = "".join(line[1:] for line in lines if line[0] in " -")
        new = "".join(line[1:] for line in lines if line[0] in " +")
        if not old or not new or old == new or source.count(new) != 1:
            raise AssertionError("confirmation-order postimage missing, changed or duplicated")
        source = source.replace(new, old, 1)
    return source


def reverse_disclosure_reveal(source):
    """Reverse only the sealed later test preparation; the earlier patch stays immutable."""
    source = reverse_confirmation_order(source)
    raw = DISCLOSURE_PATCH.read_bytes()
    if hashlib.sha256(raw).hexdigest() != DISCLOSURE_PATCH_SHA:
        raise AssertionError("reviewed disclosure patch changed")
    sections = raw.decode().split("diff --git ")
    if sections[0] or len(sections) != 2:
        raise AssertionError("unexpected disclosure patch sections")
    header, body = sections[1].split("\n", 1)
    if header != "a/" + FIXTURE + " b/" + FIXTURE:
        raise AssertionError("unexpected disclosure patch path")
    hunks = re.split(r"(?m)^@@[^\n]*\n", body)[1:]
    if not hunks:
        raise AssertionError("missing disclosure patch hunks")
    for hunk in hunks:
        lines = hunk.splitlines(keepends=True)
        if not lines or any(line[:1] not in (" ", "+", "-") for line in lines):
            raise AssertionError("unsupported disclosure patch hunk")
        old = "".join(line[1:] for line in lines if line[0] in " -")
        new = "".join(line[1:] for line in lines if line[0] in " +")
        if not old or not new or old == new or source.count(new) != 1:
            raise AssertionError("disclosure postimage missing, changed or duplicated")
        source = source.replace(new, old, 1)
    return source


def reverse_focus_wait(path, source):
    """Reverse only exact frozen postimage hunks; missing, changed or duplicated additions refuse."""
    if path not in BASELINES:
        raise AssertionError("unexpected focus-wait projection path")
    if path == FIXTURE:
        source = reverse_disclosure_reveal(reverse_scroll_idle(source))
    raw = PATCH.read_bytes()
    if hashlib.sha256(raw).hexdigest() != PATCH_SHA:
        raise AssertionError("reviewed focus-wait patch changed")
    files = {}
    for section in raw.decode().split("diff --git ")[1:]:
        header, body = section.split("\n", 1)
        before, after = header.split()
        name = before.removeprefix("a/")
        if name not in BASELINES or after != "b/" + name or name in files:
            raise AssertionError("unexpected focus-wait patch path")
        hunks = []
        for hunk in re.split(r"(?m)^@@[^\n]*\n", body)[1:]:
            lines = hunk.splitlines(keepends=True)
            if not lines or any(line[:1] not in (" ", "+", "-") for line in lines):
                raise AssertionError("unsupported focus-wait hunk")
            old = "".join(line[1:] for line in lines if line[0] in " -")
            new = "".join(line[1:] for line in lines if line[0] in " +")
            # A zero-context pure addition has no old text. Only its exact
            # SHA-sealed, unique postimage may be removed below.
            if not new or old == new:
                raise AssertionError("empty focus-wait hunk")
            hunks.append((old, new))
        if not hunks:
            raise AssertionError("missing focus-wait hunks")
        files[name] = hunks
    if set(files) != set(BASELINES):
        raise AssertionError("incomplete focus-wait patch")
    for old, new in files[path]:
        if source.count(new) != 1:
            raise AssertionError("focus-wait postimage missing, changed or duplicated")
        source = source.replace(new, old, 1)
    if hashlib.sha256(source.encode()).hexdigest() != BASELINES[path]:
        raise AssertionError("original focus-wait baseline changed")
    return source


def original_review_fixture():
    return reverse_focus_wait(FIXTURE, (ROOT / FIXTURE).read_text())


def current_review_fixture():
    """Validate the historical projection, then return the actual current source."""
    source = (ROOT / FIXTURE).read_text()
    reverse_focus_wait(FIXTURE, source)
    return source
