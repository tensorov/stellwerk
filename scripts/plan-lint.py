#!/usr/bin/env python3
"""plan-lint.py — acceptance of a packet before handing it to the worker (stdlib, no dependencies).

Checks three things, each of which already cost a real breakdown:

C1 Intersection of files without connection via depends_on (transitively).
    Origin: session #2, packets M1 packet-09 and packet-10 both modify
    `crates/stellwerk-store/src/sqlite.rs`, formally depend on each other, but
    were distributed in parallel. One worker implemented beyond the packet, and the result
    was correct only by chance.

C2  More than 3 files in files_allowed without the limit_waiver field.
    Origin: M1 packet-11 (migrations, 4 files) and M2 packet-01 (skeleton
    crate, 8 files). Both got waiver retroactively — the limit was
    unexecutable, but unexecutability was not expressed in the packet.

C3  RED-packet with non-inverted reception.
    Origin: harness acceptance session #2 had one criterion «green test»
    for all packets, because the RED packet M2 packet-01 could not be accepted
    correct, and M1 packet-01 «would pass», checking another crate.

C4  Field is given as a collapsed YAML block ('>' or '|').
    Origin: M3 packet-01, session #4. `acceptance: >` unfolds
    parser in ONE character, and the acceptance text remains in the following lines,
    which the parser does not read. The result was quiet: accept.sh classified
    RED-packet as GREEN and required passing, but C3 was silent, considering the packet
    not-RED, because the marker 'RED:' was found on a separate line. Packet passed
    not because it is correct, but because no one read the acceptance.

  C5  Revoked decision is still listed in the packet as a live indication.
      Origin: session #4, five finds in a row, and all five — on review, and
      not during writing. R4 -> Deny at any level (revoked V1), R3 -> L4Admin
[(ADR-0002), risk.unwrap_or(R0) and Option]<RiskClass> (V2), Ask without
      confirmation = Deny (V4). The check looks at the RAW text of the packet, not
      parsed fields: the command may be located in any paragraph. Line, where
      revoked solution is mentioned as PROHIBITED, it is not considered a violation —
      prohibit the old rule and there is a correct way to revoke it.

  C6  Example «<risk> + <level> -> <verdict>», where level is insufficient.
      Origin: M3 packet-03, session #4. C5 this class did not catch: it is looking for
      form «risk -> level» (table row), and examples are written in the form
      «risk + level -> verdict». On real historical text C5 found
      1 defect out of 3. Semantic check — compares the ordinal number
      level, not name matching, since in the text the level is short (L2), and
      in the contract full (L2Contributor).

Run:  scripts/plan-lint.sh              (real plans)
          scripts/plan-lint.py --self-test  (fixtures, including the store 09/10)
Return code: 0 — no violations; 1 — violations found; 2 — startup error.
"""
import argparse
import os
import re
import subprocess
import sys

MAX_FILES_DEFAULT = 3
# ADR-0003: src is counted in logical lines (excluding empty and //-comments),
# tests — fully and separately budgeted. One number for both types of lines forced
# pay for the absence of explanations and for the honest RED.
SRC_LINES_DEFAULT = 200
TEST_LINES_DEFAULT = 250
# Markers 'inverted acceptance': RED-packet must require TEST FAULT.
INVERT_MARKERS = ('! cargo', '!bash -c', 'fails', 'expected fall',
                  'should not pass', 'must fall', 'not green')
KEY_RE = re.compile(r'^([a-z_][a-z0-9_]*):\s*(.*)$')
# N1/TUI and early N2 write fields in bold: `**depends_on:** [..]`. On one line
# there are several, separated `·`, so the line is divided before parsing.
BOLD_KEY_RE = re.compile(r'^\*\*([a-z_][a-z0-9_]*):\*\*\s*(.*)$')


def parse(path):
    """Get the frontmatter of the packet: flat key: value until the end of the block marker.

    The boundary of the block — `---` or the first header `##`, not the first empty line.
    Line break indicates that a valid packet with an empty line between
    header and metadata was not parsed at all: `parse()` returning empty, the packet
    was excluded from the sample, and the linter printed "no packets" instead of the result of the check.

    Continue value — a line without `key:` — attaches to the previous field,
    so a long field is not truncated to the first line. Folded block (`>` or `|`)
    still does not deploy: its deployment changes the lint contract broader than this
    fix, and it is responsible for C4.
    """
    with open(path, encoding='utf-8') as fh:
        raw = fh.read()

    data = {}
    folded = []

    # Check for N2 YAML frontmatter format (starts with ---)
    if raw.strip().startswith('---'):
        # Parse YAML frontmatter
        # Find end of frontmatter
        parts = raw.split('---', 2)
        if len(parts) >= 3:
            frontmatter = parts[1]
            body = parts[2]
            # Parse frontmatter
            prev = None
            for line in frontmatter.splitlines():
                stripped = line.strip()
                if not stripped or stripped.startswith('#'):
                    continue
                # Check for list item
                if stripped.startswith('- '):
                    if prev and prev in data:
                        # Append to previous list
                        item = stripped[2:].strip().strip('"\'').strip("'")
                        if data[prev] and data[prev] != '[]':
                            # If it's already a list representation
                            if data[prev].startswith('['):
                                data[prev] = data[prev][:-1] + ', ' + item + ']'
                            else:
                                data[prev] = '[' + data[prev] + ', ' + item + ']'
                        else:
                            data[prev] = '[' + item + ']'
                    continue
                m = KEY_RE.match(stripped)
                if m:
                    key, val = m.group(1), m.group(2).strip()
                    prev = key
                    if val in ('>', '|'):
                        folded.append(key)
                    if val == '':
                        data[key] = '[]'  # Will be filled by list items
                    else:
                        data[key] = val
                elif line.startswith((' ', '\t')) and prev is not None and stripped != '':
                    # Continuation
                    if data.get(prev, '').startswith('[') and data[prev].endswith(']'):
                        # Try to add as list item
                        item = stripped.strip().strip('- ').strip().strip('"\'').strip("'")
                        if item and not item.startswith('-'):
                            data[prev] = data[prev][:-1] + ', ' + item + ']'
                    else:
                        data[prev] = (data[prev] + ' ' + stripped).strip()
            # Parse body sections
            # goal from ## Why
            m_goal = re.search(r'##\s*Why\s*\n(.*?)(?=\n##\s|\Z)', body, re.DOTALL)
            if m_goal:
                goal_text = m_goal.group(1).strip()
                # Get first non-empty line
                for gl in goal_text.splitlines():
                    gls = gl.strip()
                    if gls and not gls.startswith('#'):
                        data['goal'] = gls
                        break
                if 'goal' not in data and goal_text:
                    # Take first paragraph
                    data['goal'] = goal_text.split('\n\n')[0].strip().replace('\n', ' ')
            # acceptance: ## RED when present, else ## Acceptance
            m_red = re.search(r'##\s*RED\s*\n(.*?)(?=\n##\s|\Z)', body, re.DOTALL)
            if m_red:
                red_text = m_red.group(1).strip()
                data['acceptance'] = red_text.replace('\n', ' ')
                data['_phase_red'] = True
            else:
                m_acc = re.search(r'##\s*Receipt\s*\n(.*?)(?=\n##\s|\Z)', body, re.DOTALL)
                if m_acc:
                    acc_text = m_acc.group(1).strip()
                    # Extract code block content if present
                    m_code = re.search(r'```\n(.*?)```', acc_text, re.DOTALL)
                    if m_code:
                        acc_text = m_code.group(1).strip()
                    data['acceptance'] = acc_text.replace('\n', ' ')
            if folded:
                data['_folded'] = folded
            return data or None

    # Original format
    head = []
    with open(path, encoding='utf-8') as fh:
        for line in fh:
            line = line.rstrip('\n')
            stripped = line.strip()
            if stripped == '---' or stripped.startswith('## '):
                break
            head.append(line)
    # Header — exactly the first line. Taking 'all non-empty lines in sequence' is not possible:
    # After the header, there are no empty lines for M1 packages, and the entire frontmatter would go into
    # the header, leaving no fields remaining — the M1 package would silently be excluded from the check.
    if not head or not head[0].startswith('#'):
        return None
    data = {}
    folded = []
    prev = None
    for line in head[1:]:
        m = KEY_RE.match(line.strip())
        if m:
            key, val = m.group(1), m.group(2).strip()
            prev = key
            if val in ('>', '|'):
                folded.append(key)
            data[key] = val
        elif line.strip() == '' or line.startswith((' ', '\t')):
            # Empty line inside block and indent — continuation of the previous field.
            if prev is not None and line.strip() != '':
                data[prev] = (data[prev] + ' ' + line.strip()).strip()
    # N1/TUI and early N2 define fields in bold and sections, not YAML-frontmatter.
    # The entire text is scanned: limit_waiver is in the body, not in the header.
    for line in raw.splitlines():
        for seg in line.split('·'):
            m = BOLD_KEY_RE.match(seg.strip())
            if m:
                data.setdefault(m.group(1), m.group(2).strip())

    def section(name):
        m = re.search(r'^##\s*%s\b[^\n]*\n(.*?)(?=\n##\s|\Z)' % name,
                      raw, re.DOTALL | re.MULTILINE)
        return m.group(1).strip() if m else None

    files_text = section('files_allowed')
    if files_text is not None:
        paths = []
        for line in files_text.splitlines():
            s = line.strip()
            if not s.startswith('- '):
                continue
            item = s[2:].strip()
            m = re.match(r'`([^`]+)`', item)
            paths.append(m.group(1) if m else item.split(' — ')[0].strip())
        if paths:
            data.setdefault('files_allowed', ', '.join(paths))

    goal_text = section('Task') or section('Why')
    if goal_text:
        for gl in goal_text.splitlines():
            gls = gl.strip()
            if gls and not gls.startswith('#'):
                data.setdefault('goal', gls)
                break

    red_text = section('RED')
    if red_text is not None:
        data.setdefault('acceptance', red_text.replace('\n', ' '))
        data['_phase_red'] = True
    else:
        acc_text = section('Acceptance')
        if acc_text is not None:
            m_code = re.search(r'```\n(.*?)```', acc_text, re.DOTALL)
            acc = m_code.group(1).strip() if m_code else acc_text
            data.setdefault('acceptance', acc.replace('\n', ' '))
    if folded:
        data['_folded'] = folded
    return data or None


def split_list(value):
    if not value:
        return []
    v = value.strip()
    if v in ('—', '-', 'none'):
        return []
    v = v.strip('[]')
    return [x.strip().strip('`"\'') for x in v.split(',') if x.strip()]


# Marker RED looks for PO at the boundary of the word, not as a substring. Substring caused false
# trigger on 'required_level': in the word 'required' the letters r-e-d are on
# positions 5-7, so any packet mentioning the predicate required_level,
# was declared a RED packet. This was ONE of two defects on M1 packet-13; the other —
# Independent token 'RED-step' at the beginning of its acceptance, which is the boundary of the word
# Catches legally. The packet is not RED: its result is 0 failed, and the falling test in it is only
# First step of discipline. Therefore, the formulation is corrected, not the detector.
RED_RE = re.compile(r'\bred\b')
# Declaration of RED packet - a marker at the BEGINNING of the field, not any mention in the text.
# Earlier, everything acceptance was mixed here, and the GREEN packet referring to acceptance
# on "both RED packets", it was declared RED: C3 falsely triggered (M3/packet-04).
# All RED packets declare a marker either in goal, or at the beginning of acceptance.
RED_LEAD_RE = re.compile(r'^\s*RED\b', re.IGNORECASE)

# C5 — revoked solutions, still written in the packet. Each template means
# "decision that the owner has already revoked", and appears in the packet text as
# a live indication, not as a prohibition.
REVOKED = (
    (re.compile(r'R4\s*[→-]>?\s*Deny\s+with\s+any\s+level'), 'R4=Deny at any level (revoked V1)'),
    # The key and value are separated by either an arrow (prose), or a vertical bar
    # (table), while the actual identifiers are almost always in backticks. The first version
    # of the template required an arrow and did not allow backticks — and therefore missed
    # both lines of the outdated tables that needed to be caught. Glue allows
    # spaces, dashes, backticks and arrows in any combination.
    (re.compile(r'R3`?[\s`|]*[→\\-]?[\s`|]*`?L4Admin'), 'R3=L4Admin (revoked ADR-0002)'),
    (re.compile(r'risk\.unwrap_or\(R0\)'), 'risk.unwrap_or(R0) (revoked B2)'),
    (re.compile(r'pub risk: Option<RiskClass>'), 'Option<RiskClass> (revoked B2)'),
    (re.compile(r'`?Ask`?\s+without\s+confirmation\s*=\s*`?Deny'),
     'Ask without confirmation = Deny (revoked B4)'),
)
# C6 — test example of the form «<risk> + <level> -> <verdict>», where level is NOT SUFFICIENT
# for this risk, and the verdict is not Deny. C5 catches only the form «risk -> level»
# (table row) and is silent on the form «risk + level -> verdict», which is written
# examples in packet-03. Semantic check: the ordinal number is compared
# level, not name coincidence, because in the text the level is written briefly (L2),
# but in the contract - fully (L2Contributor).
LEVEL_ORDER = ('L0Local', 'L1SharedRead', 'L2Contributor', 'L3Maintainer',
               'L4Admin', 'L5Owner')
# Required level by risk. R3 raised to L5Owner ADR-0002; R4 remains L5Owner (V1).
RISK_REQUIRES = {'0': 0, '1': 2, '2': 3, '3': 5, '4': 5, '5': 5}
# C7 - documented risk_class table against the actual matrix in
# contract.rs. Origin: F-2026-09-27-07. Three "sources of truth" (M1-05,
# M1-06, M3/REVIEW) diverged with code: documents stated R3 = L5Owner, but
# contract.rs contained L4Admin. Merge fixed this, but nothing prevented
# divergence again on the first level change.
CONTRACT_RE = re.compile(r'RiskClass::(R[0-5])\s*=>\s*PolicyLevel::(\w+)')
DOC_ROW_RE = re.compile(r'^\|\s*\*?\*?(R[0-5])\*?\*?\s*\|\s*`?([^|`]+?)`?\s*\|')
# The 'Table of Sources of Truth' must be in these three files: exactly on them
# References REVIEW.md §1, asserting their identity.
TABLE_DOCS = ('.sisyphus/plans/M1/packet-05.md',
              '.sisyphus/plans/M1/packet-06.md',
              '.sisyphus/plans/M3/REVIEW.md')

QUOTED_RE = re.compile(r'«[^»]*»')
PAIR_RE = re.compile(r'`?R([0-5])`?\s*\+\s*`?(L[0-5])`?\s*(?:→|->)\s*`?(Ask|Allow|Deny)')

# The line where the revoked decision is REFERRED TO as revoked or prohibited, is not
# a violation: prohibiting the application of the old rule is the correct way to revoke it.
EXEMPT = re.compile(r'ran earlier|was |was$|prohibited|does not express|previous|canceled|revoked'
                    r'cannot|does not have the right|should not', re.IGNORECASE)


def is_red(p):
    if RED_LEAD_RE.match(p.get('acceptance', '')):
        return True
    if RED_LEAD_RE.match(p.get('goal', '')):
        return True
    return False


def norm_dep(value, known):
    """depends_on are written briefly ('01'), and packets are called 'packet-01'."""
    v = value.strip().lstrip('0') or '0'
    for cand in ('packet-%s' % value.strip().zfill(2), 'packet-%s' % value.strip(),
                 value.strip()):
        if cand in known:
            return cand
    return value.strip()


def load_plan(plan_dir):
    """All packets milestone: .sisyphus/plans/<M>/packet-*.md (nested layout)."""
    out = []
    if not os.path.isdir(plan_dir):
        return out
    for name in sorted(os.listdir(plan_dir)):
        if re.match(r'^packet-[\w-]+\.md$', name):
            p = parse(os.path.join(plan_dir, name))
            if p:
                out.append((name[:-3], p))
    return out


def load_raw(plan_dir):
    """Raw text of packets with line numbers: C5 searches for revoked solutions in the text,
    not in the parsed fields, because the directive may be located in any paragraph."""
    out = []
    if not os.path.isdir(plan_dir):
        return out
    for name in sorted(os.listdir(plan_dir)):
        if re.match(r'^packet-[\w-]+\.md$', name):
            path = os.path.join(plan_dir, name)
            with open(path, encoding='utf-8') as fh:
                lines = [(i, l.rstrip('\n')) for i, l in enumerate(fh, 1)]
            out.append((name[:-3], lines))
    return out


def _reachable(src, dst, deps):
    seen = set()
    stack = [src]
    while stack:
        cur = stack.pop()
        for nxt in deps.get(cur, ()):
            if nxt == dst:
                return True
            if nxt not in seen:
                seen.add(nxt)
                stack.append(nxt)
    return False


def related(a, b, deps):
    """Is there a dependency between a and b, transitively, in either direction.

    The dependency is bidirectional in meaning: «B depends on A» makes a pair of
    dependencies sequential exactly as «A depends on B». Checking only in one
    direction gave false C1 on correct chains.
    """
    if a == b:
        return True
    return _reachable(a, b, deps) or _reachable(b, a, deps)


def _norm_level(v):
    return v.replace('`', '').replace('**', '').strip()


def check_risk_tables(root):
    """C7: lines risk_class in documents against the matrix in contract.rs.

    Returns a list of violations. Three things are checked:
      * each line in each of the three documents against contract.rs (code —
        source of truth, the document is obligated to comply with it);
      * the three documents against each other, since REVIEW.md §1 claims their
        identity, and this claim has not yet been verified.
    """
    bad = []
    cpath = os.path.join(root, 'crates/stellwerk-core/src/contract.rs')
    if not os.path.exists(cpath):
        return bad
    code = {}
    with open(cpath, encoding='utf-8') as fh:
        for line in fh:
            g = CONTRACT_RE.search(line)
            if g:
                code[g.group(1)] = g.group(2)
    if not code:
        return bad
    docs = {}
    for rel in TABLE_DOCS:
        p = os.path.join(root, rel)
        rows = {}
        if not os.path.exists(p):
            bad.append(('C7', os.path.basename(p), 'file with risk_class table is missing'))
            continue
        with open(p, encoding='utf-8') as fh:
            for line in fh:
                g = DOC_ROW_RE.match(line)
                if g:
                    # Collecting ALL occurrences, not the first. setdefault was silent
                    # on the document with two conflicting lines R3, and such
                    # the document would pass the check, identical in all aspects
                    # approved.
                    rows.setdefault(g.group(1), []).append(_norm_level(g.group(2)))
        docs[rel] = rows
    for rel, rows in docs.items():
        name = '%s/%s' % (rel.split('/')[-2], rel.split('/')[-1])
        for risk, want in code.items():
            vals = rows.get(risk)
            if not vals:
                bad.append(('C7', name, 'line %s present in contract.rs, but not in the table' % risk))
                continue
            if len(set(vals)) > 1:
                bad.append(('C7', name, 'line %s repeats with different values: %s'
                            % (risk, ', '.join(sorted(set(vals))))))
            elif vals[0] != want:
                bad.append(('C7', name, '%s: in the document %s, in contract.rs %s' % (risk, vals[0], want)))
    # Identity of the three tables among themselves
    ref_rel, ref = TABLE_DOCS[0], docs.get(TABLE_DOCS[0], {})
    for rel, rows in docs.items():
        if rel == ref_rel:
            continue
        for risk in sorted(set(ref) | set(rows)):
            a, b = set(ref.get(risk, [])), set(rows.get(risk, []))
            if a != b:
                bad.append(('C7', os.path.basename(rel),
                            'Rows %s Split from %s: %s against %s'
                            % (risk, os.path.basename(ref_rel),
                               ','.join(sorted(a)) or '—', ','.join(sorted(b)) or '—')))
    return bad


PACKET_RE = re.compile(r'^packet-[0-9a-z]+\.md$')
FILES_RE = re.compile(r'^files_allowed:\s*\[(.*?)\]', re.M)
DEPENDS_RE = re.compile(r'^depends_on:\s*\[(.*?)\]', re.M)
WAIVER_RE = re.compile(r'^overlap_waiver:', re.M)


def _collect_packets(root):
    """All packets of all milestone: (milestone, name, text)."""
    base = os.path.join(root, CANON_PLANS)
    out = []
    if not os.path.isdir(base):
        return out
    for ms in sorted(os.listdir(base)):
        if ms in ('_archive', '.omo') or ms.startswith('.'):
            continue
        d = os.path.join(base, ms)
        if not os.path.isdir(d):
            continue
        for fn in sorted(os.listdir(d)):
            if PACKET_RE.match(fn):
                # Number without prefix `packet-`: further name is collected as
                # '<ms>/packet-<n>Saving the prefix gave
                # `M2/packet-packet-01`, and then `M2-09` in depends_on never
                # matched the file owner — that is, ordered pairs
                # caught as violations, and empty ones passed.
                with open(os.path.join(d, fn), encoding='utf-8') as fh:
                    out.append((ms, fn[len('packet-'):-3], fh.read()))
    return out


def _deps_of(ms, text):
    """depends_on -> full names of packets.

    Record `01` Inside M4 means M4/packet-01, and `M2-12` means M2/packet-12.
    Mixing them is not allowed: otherwise `M2-09` inside M4 will not match `M2/09`, and
    check C9 will decide that the order is not declared, although it is declared.
    """
    m = DEPENDS_RE.search(text)
    if not m:
        return set()
    out = set()
    for raw in m.group(1).split(','):
        raw = raw.strip()
        if not raw or raw == '\u2014':
            continue
        if '/' in raw:
            parts = raw.split('/')
            if len(parts) == 2:
                dep_ms = parts[0]
                dep_id = parts[1]
                out.add('%s/packet-%s' % (dep_ms, dep_id))
                continue
        if '-' in raw:
            prefix = raw.split('-')[0]
            if re.match(r'^(M\d*|N\d*|TUI|H\d*)$', prefix):
                out.add('%s/packet-%s' % (prefix, raw.split('-', 1)[1]))
                continue
        out.add('%s/packet-%s' % (ms, raw))
    return out


def check_cross_milestone_overlap(root):
    """C9 — file is declared in packets OF DIFFERENT milestones without declared order."""
    packets = _collect_packets(root)
    claims = {}
    for ms, name, text in packets:
        files = []
        parsed = None
        try:
            import tempfile
            with tempfile.NamedTemporaryFile(mode='w', suffix='.md', delete=False, encoding='utf-8') as tf:
                tf.write(text)
                tfname = tf.name
            parsed = parse(tfname)
            os.unlink(tfname)
        except Exception:
            parsed = None
        if parsed:
            files = split_list(parsed.get('files_allowed') or parsed.get('allowed_changes') or '')
        if not files:
            m = FILES_RE.search(text)
            if m:
                for path in m.group(1).split(','):
                    path = path.strip()
                    if path:
                        files.append(path)
            m2 = re.search(r'^allowed_changes:\s*\[(.*?)\]', text, re.M)
            if m2:
                for path in m2.group(1).split(','):
                    path = path.strip().strip('"\'')
                    if path:
                        files.append(path)
            for section_name in ('files_allowed', 'allowed_changes'):
                sec = re.search(r'^##\s*%s\b[^\n]*\n(.*?)(?=\n##\s|\Z)' % section_name,
                                text, re.DOTALL | re.MULTILINE)
                if sec:
                    for line in sec.group(1).splitlines():
                        s = line.strip()
                        if s.startswith('- '):
                            item = s[2:].strip()
                            mm = re.match(r'`([^`]+)`', item)
                            if mm:
                                files.append(mm.group(1))
                            else:
                                files.append(item.split(' — ')[0].strip())
        for path in files:
            path = path.strip().strip('`"\'')
            if path.startswith('crates/'):
                claims.setdefault(path, []).append((ms, name, text))
    bad = []
    for path, holders in sorted(claims.items()):
        # Only unordered pairs, and one report per pair: otherwise
        # the direction "A declares B" is able to take effect before it is checked
        # "B declares A", and the ordered pair would be read as a violation.
        for i in range(len(holders)):
            for j in range(i + 1, len(holders)):
                a_ms, a_name, a_text = holders[i]
                b_ms, b_name, b_text = holders[j]
                if a_ms == b_ms:
                    continue  # this already catches C1 inside milestone
                a_id = '%s/packet-%s' % (a_ms, a_name)
                b_id = '%s/packet-%s' % (b_ms, b_name)
                # The pair is ordered if either one of the participants declares the other.
                if b_id in _deps_of(a_ms, a_text) or a_id in _deps_of(b_ms, b_text):
                    continue
                if WAIVER_RE.search(a_text) or WAIVER_RE.search(b_text):
                    continue  # Intersection is acknowledged and justified
                bad.append(('C9', path,
                            '%s and %s Declared on one file, but order is not '
                            'declared in one depends_on' % (a_id, b_id)))
    return bad


CANON_PLANS = '.sisyphus/plans'
MIRROR_PLANS = '.omo/plans'


def _short(value, limit=70):
    """Field value in the report is truncated: acceptance is often on half a page, and
    parsing becomes unreadable exactly where it is needed."""
    if value is None:
        return '—'
    return value if len(value) <= limit else value[:limit] + '…'


def check_mirror_drift(root):
    """C8 — the packet mirror has spread with the canon.

    F-2026-09-27-12: `.omo/plans` — not a source, but a mirror, and it is **additive in
    creation and blind to changes**. Proven case: new `packet-03a/03b`
    in the mirror, but change `packet-04.md` (`depends_on: [03]` ->
    `[03a, 03b]`) — no. On the same set of packet packages, canon gives 0 violations, while
    mirror gives 10. If such a mirror is ever included in the distribution, the worker will get
    a packet with a non-existent dependency.

    Both directions of divergence are checked:
      * the packet exists in both trees, but the content has diverged -> silent drift;
      * the packet exists only in the mirror -> zombie, which looks like a regular one.
    """
    bad = []
    canon_root = os.path.join(root, CANON_PLANS)
    mirror_root = os.path.join(root, MIRROR_PLANS)
    if not (os.path.isdir(canon_root) and os.path.isdir(mirror_root)):
        return bad
    for dirpath, _dirs, files in os.walk(mirror_root):
        # Archive — conscious storage of discarded versions, not zombies.
        if os.path.basename(dirpath) == '_archive':
            continue
        rel = os.path.relpath(dirpath, mirror_root)
        for name in sorted(files):
            if not name.startswith('packet-') or not name.endswith('.md'):
                continue
            mirror_file = os.path.join(dirpath, name)
            canon_file = os.path.join(canon_root, rel, name)
            if not os.path.exists(canon_file):
                bad.append(('C8', '%s/%s' % (rel, name),
                            'It exists in the mirror but not in the canon: a zombie packet is not suitable for distribution'))
                continue
            with open(mirror_file, encoding='utf-8') as fh:
                mirrored = fh.read()
            with open(canon_file, encoding='utf-8') as fh:
                canonical = fh.read()
            if mirrored != canonical:
                for field in ('depends_on', 'files_allowed', 'goal', 'acceptance'):
                    a = next((l for l in canonical.split('\n') if l.startswith(field + ':')), None)
                    b = next((l for l in mirrored.split('\n') if l.startswith(field + ':')), None)
                    if a != b:
                        bad.append(('C8', '%s/%s' % (rel, name),
                                    'mirror disengaged from canon: %s — canon `%s` against the mirror `%s`'
                                    % (field, _short(a), _short(b))))


    return bad


def is_test_path(path):
    """Test budget — by location, not by name: `src/x_test.rs` this src."""
    return 'tests' in path.replace('\\', '/').split('/')


def is_plan_path(path):
    """File packet out of budget: this is a task for the worker, not a change under review."""
    return '.sisyphus/plans' in path.replace('\\', '/')


def added_counts(diff_text):
    """(logical lines src, full lines tests) from unified diff.

    Considered added commit, not current file size: otherwise, the packet,
    adding ten lines to the overall file, is penalized for others' code.
    """
    src = tests = 0
    cur = ''
    for line in diff_text.splitlines():
        if line.startswith('+++ b/'):
            cur = line[6:]
        elif line.startswith('+') and not line.startswith('+++') and cur not in ('', '/dev/null'):
            if is_plan_path(cur):
                continue
            body = line[1:]
            if is_test_path(cur):
                tests += 1
            elif body.strip() and not body.strip().startswith('//'):
                src += 1
    return src, tests


def budget_violations(name, src, tests, src_limit=SRC_LINES_DEFAULT,
                      test_limit=TEST_LINES_DEFAULT):
    bad = []
    if src > src_limit:
        bad.append(('C2', name, 'src %d logical lines (limit %d)' % (src, src_limit)))
    if tests > test_limit:
        bad.append(('C2', name, 'tests %d lines (limit %d)' % (tests, test_limit)))
    return bad


def measure_commit(root, ref, src_limit=SRC_LINES_DEFAULT, test_limit=TEST_LINES_DEFAULT):
    """C2 by diff commit. Unmeasured diff - violation, not 'pure'."""
    proc = subprocess.run(['git', '-C', root, 'diff', '%s^1' % ref, ref, '--unified=0'],
                          capture_output=True, text=True)
    if proc.returncode != 0:
        return [('C2', ref, 'Diff not measured: %s'
                 % (proc.stderr.strip().split('\n')[0][:70]))]
    return budget_violations(ref, *added_counts(proc.stdout), src_limit, test_limit)


def check(plan_name, packets, raw_packets=(), max_files=MAX_FILES_DEFAULT):
    """Return list of violations: (code, packet, message)."""
    known = {n for n, _ in packets}
    deps = {name: [norm_dep(d, known) for d in split_list(p.get('depends_on'))]
            for name, p in packets}
    files = {name: [f for f in split_list(p.get('files_allowed'))] for name, p in packets}
    bad = []
    names = [n for n, _ in packets]

    # C1 - intersection of files without link via depends_on
    for i, a in enumerate(names):
        for b in names[i + 1:]:
            if related(a, b, deps):
                continue
            shared = set(files[a]) & set(files[b])
            if shared:
                bad.append(('C1', a, 'Intersects with %s By files %s, but no link through depends_on'
                            % (b, ', '.join(sorted(shared)))))
                bad.append(('C1', b, 'Intersects with %s By files %s, but no link through depends_on'
                            % (a, ', '.join(sorted(shared)))))

    # C2 - file limit without waiver
    for name in names:
        n = len(files[name])
        waiver = packets[names.index(name)][1].get('limit_waiver', '')
        if n > max_files and not waiver.strip():
            bad.append(('C2', name, '%d files (limit %d) without the limit_waiver field'
                        % (n, max_files)))

    # C3 — RED-packet with non-inverted acceptance
    for name, p in packets:
        if is_red(p):
            acc = p.get('acceptance', '').lower()
            if not any(m in acc for m in INVERT_MARKERS):
                bad.append(('C3', name, 'RED-packet, but acceptance is not inverted: no fall marker'))

    # C6 — example "risk + level -> verdict" with insufficient level
    for name, raw in raw_packets:
        for lineno, line in raw:
            # Link to the corrected example is enclosed in brackets, and it should not be
            # check: «earlier was recorded as «R2 + L2 -> Ask»» — this is a quote
            # Incorrect option, not a directive. Structural feature is more reliable.
            # list of words: verbal ("earlier stood") did not match with "earlier was"
            # Recorded, and the check continued to complain about its own correction.
            bare = QUOTED_RE.sub(' ', line)
            if EXEMPT.search(bare):
                continue
            for risk, lvl, verdict in PAIR_RE.findall(bare):
                need, have = RISK_REQUIRES[risk], int(lvl[1])
                if verdict in ('Ask', 'Allow') and have < need:
                    bad.append(('C6', name,
                                'line %d: %s requires %s, indicated %s, and the verdict %s — '
                                'At a low level, it should be Deny'
                                % (lineno, 'R' + risk, LEVEL_ORDER[need],
                                   LEVEL_ORDER[have], verdict)))

    # C5 — the revoked decision is still listed as a live instruction
    for name, raw in raw_packets:
        for lineno, line in raw:
            for rx, why in REVOKED:
                if rx.search(line) and not EXEMPT.search(line):
                    bad.append(('C5', name, 'line %d: %s' % (lineno, why)))

    # C4 — the field is set with a compressed block: the value is silently truncated to the marker
    for name, p in packets:
        for key in p.get('_folded', ()):
            bad.append(('C4', name,
                        'field %s Set with a compressed block: the value is truncated to '
                        'one character, acceptance and the marker RED are silently lost' % key))

    return bad


# ── fixture self-check ────────────────────────────────────────────────
def self_test():
    fails = []

    ran = []

    def expect(cond, label):
        ran.append(label)
        print('  %s %s' % ('ok  ' if cond else 'FAIL', label))
        if not cond:
            fails.append(label)

    # 0) RED-fixture packet: empty line between header and metadata.
    #    Before fixing, parse() was failing on the first empty line, and the packet was excluded
    #    from checking entirely, and the linter printed "no packets" instead of the result.
    here = os.path.dirname(os.path.abspath(__file__))
    fixture = os.path.join(here, "tests", "plan-lint-parse-fixture.md")
    parsed = parse(fixture) if os.path.exists(fixture) else None
    expect(
        parsed is not None and parsed.get("plan_id") == "TEST",
        "An empty line in metadata does not break the parsing of the packet",
    )
    expect(
        bool(parsed) and str(parsed.get("files_allowed", "")) == "[a.rs]",
        "The field value is read in its entirety, not truncated to the first line",
    )
    # Regression on current packets. The fixture checks a special case, while the live
    # run is the only one that caught the regression introduced by this same fix:
    # self-test was green, and M1/M2/M4/M5 stopped being able to fully understand it.
    plans_root = os.path.join(os.path.dirname(here), ".sisyphus", "plans")
    physical = parsed_count = 0
    unreadable = []
    for milestone in sorted(os.listdir(plans_root)) if os.path.isdir(plans_root) else []:
        mdir = os.path.join(plans_root, milestone)
        if not os.path.isdir(mdir):
            continue
        for name in sorted(os.listdir(mdir)):
            # The same selection as in load_plan: packet-NN.result.md — artifact
            # of the result, not the packet, and considering it a packet means requiring
            # metadata from a file that is not a packet.
            if not re.match(r"^packet-[\w-]+\.md$", name):
                continue
            physical += 1
            if parse(os.path.join(mdir, name)) is not None:
                parsed_count += 1
            else:
                unreadable.append("%s/%s" % (milestone, name))
    # Known unreadable packets: they have a block-quote before the header, and
    # they were never parsed - neither by the old nor the new parser. This is a separate defect
    # (fixed as FINDING), not a consequence of a fix. The list is explicit, so that
    # new unverified rule still drops the test.
    known_unparsed = {"M2/packet-12.md", "M3/packet-12.md"}
    known_present = {n for n in known_unparsed
                     if os.path.exists(os.path.join(plans_root, n))}
    unexpected = sorted(set(unreadable) - known_unparsed)
    expect(
        physical > 0 and parsed_count + len(known_present) == physical and not unexpected,
        "all packets except known unreadable ones are parsed: %d from %d%s"
        % (parsed_count, physical, ("; unexpectedly unread: " + ", ".join(unexpected)) if unexpected else ""),
    )

    junk = os.path.join(here, "tests", "plan-lint-no-title.tmp")
    with open(junk, "w", encoding="utf-8") as fh:
        fh.write("plan_id: X\ngoal: g\n")
    expect(parse(junk) is None, "file without header is not a packet")
    os.remove(junk)

    # 1) clean plan: sequential chain on common file — no violations
    ok = [
        ('packet-01', {'goal': 'g', 'files_allowed': 'a.rs', 'depends_on': '—',
                       'acceptance': 'x -> exit 0'}),
        ('packet-02', {'goal': 'g', 'files_allowed': 'a.rs', 'depends_on': '01',
                       'acceptance': 'x -> exit 0'}),
    ]
    expect(not check('T', ok), 'sequential chain on shared file passes')

    # 2) SESSION REPRODUCTION #2: packet-09 and packet-10 both write to sqlite.rs
    #    but depends_on for both refers only to 07/08 — there is no connection between them.
    store0910 = [
        ('packet-08', {'goal': 'g', 'files_allowed': 'sqlite.rs', 'depends_on': '07',
                       'acceptance': 'x -> exit 0'}),
        ('packet-09', {'goal': 'g', 'files_allowed': 'sqlite.rs', 'depends_on': '08',
                       'acceptance': 'x -> exit 0'}),
        ('packet-10', {'goal': 'g', 'files_allowed': 'sqlite.rs', 'depends_on': '08',
                       'acceptance': 'x -> exit 0'}),
    ]
    v = check('T', store0910)
    expect(any(c == 'C1' for c, _, _ in v),
           'random store 09/10 (shared file, no connection) catches C1')

    # 3) C1 is removed by explicit link
    fixed = [
        ('packet-09', {'goal': 'g', 'files_allowed': 'sqlite.rs', 'depends_on': '08',
                       'acceptance': 'x -> exit 0'}),
        ('packet-10', {'goal': 'g', 'files_allowed': 'sqlite.rs', 'depends_on': '09',
                       'acceptance': 'x -> exit 0'}),
    ]
    expect(not check('T', fixed), 'C1 is removed by explicit link 09←10')

    # 4) C2: 4 files without waiver - violation; with waiver - clean
    four = [('packet-x', {'goal': 'g', 'files_allowed': 'a,b,c,d', 'depends_on': '—',
                          'acceptance': 'x -> exit 0'})]
    expect(any(c == 'C2' for c, _, _ in check('T', four)), 'C2 catches 4 files without waiver')
    four_ok = [('packet-x', {'goal': 'g', 'files_allowed': 'a,b,c,d', 'depends_on': '—',
                             'acceptance': 'x -> exit 0',
                             'limit_waiver': 'include_str: migration and registration — one unit'})]
    expect(not check('T', four_ok), 'C2 is removed by the limit_waiver field')

    # 4a) C2, part on the strings (ADR-0003): budget is added by packet, not
    #     current file size. Otherwise, all packets touching one file get
    #     its full size and 'violate' the limit in retrospect.
    def _add(path, lines, comments=0):
        body = ['// invariant'] * comments + ['line'] * lines
        return '+++ b/%s\n@@ -0,0 +1,%d @@\n%s' % (
            path, len(body), '\n'.join('+' + l for l in body))

    def _src(diff_text):
        return added_counts(diff_text)[0]

    def _tst(diff_text):
        return added_counts(diff_text)[1]

    over = _add('crates/x/src/lib.rs', 201, comments=150)
    expect(_src(over) == 201, '201 logical line src is counted as 201, not 351')
    expect(bool(budget_violations('p', *added_counts(over))),
           'C2 catches the src overflow at 150 comments')
    at200 = _add('crates/y/src/lib.rs', 200, comments=150)
    expect(not budget_violations('p', *added_counts(at200)),
           'C2 clean on 200 logical lines src with comments')
    t251, t250 = _add('crates/x/tests/big.rs', 251), _add('crates/y/tests/big.rs', 250)
    expect(_tst(t251) == 251 and _tst(t250) == 250,
           'Tests are considered fully, including empty lines')
    expect(bool(budget_violations('p', *added_counts(t251)))
           and not budget_violations('p', *added_counts(t250)),
           'C2 catches 251 test line and clean on 250')
    fake = _add('crates/z/src/session_test.rs', 201)
    expect(any('src' in m for _, _, m in budget_violations('p', *added_counts(fake))),
           'File with test name outside tests/ is considered src')
    import subprocess as _spr
    _repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    expect(bool(measure_commit(_repo, 'no-such-ref-0000')),
           'C2 catches unmeasured diff: absence of measurement does not pass as purity')
    plan = _add('.sisyphus/plans/M9/packet-99.md', 300)
    expect(added_counts(plan) == (0, 0) and not budget_violations('p', *added_counts(plan)),
           'file package out of budget: plan is a task, not a change under review')
    doc = _add('docs/adr/0004-x.md', 201)
    expect(bool(budget_violations('p', *added_counts(doc))),
           'ADR goes into src-budget logically, no separate category')

    # 5) C3: RED-package with direct reception - violation; inverted - pure
    red_bad = [('packet-r', {'goal': 'RED: specification', 'files_allowed': 'a.rs',
                             'depends_on': '—', 'acceptance': 'cargo test -p x -> 11 passed'})]
    expect(any(c == 'C3' for c, _, _ in check('T', red_bad)),
           'C3 catches RED-packet with non-inverted reception')
    red_ok = [('packet-r', {'goal': 'RED: specification', 'files_allowed': 'a.rs',
                            'depends_on': '—',
                            'acceptance': '! cargo test -p x → exit 0 (fails on assert)'})]
    expect(not check('T', red_ok), 'C3 is removed with inverted reception')

    # 6) GREEN-packet direct receipt — no violations (do not confuse with C3)
    green = [('packet-g', {'goal': 'implementation', 'files_allowed': 'a.rs', 'depends_on': '—',
                           'acceptance': 'cargo test -p x -> 11 passed; 0 failed'})]
    expect(not check('T', green), 'GREEN-packet with direct receipt is not caught by C3')
    # 6) C4: compressed value is truncated silently — caught
    folded_bad = [('packet-f', {'goal': 'GREEN: specification', 'files_allowed': 'a.rs',
                                'acceptance': '>', '_folded': ['acceptance']})]
    expect(any(c == 'C4' for c, _, _ in check('T', folded_bad)),
           'C4 catches the field defined by the compressed block')
    expect(not check('T', [('packet-ok', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                                          'acceptance': 'exit 0'})]),
           'C4 does not trigger on a regular single-line field')
    # 7) is_red: 'required_level' contains letters r-e-d, but this IS NOT the RED marker
    required_level_pkt = [
        ('packet-req', {'goal': 'GREEN: predicate change',
                        'files_allowed': 'a.rs',
                        'acceptance': 'risk_level_policy -> 0 failed; '
                                      'r4_r5_require_owner and required_level_monotonic '
                                      'passes without changes'})]
    expect(not any(c == 'C3' for c, _, _ in check('T', required_level_pkt)),
           'is_red does not trigger on required_level (substring requi-RED)')
    expect(is_red({'goal': 'RED: specification', 'acceptance': 'fails'}),
           'is_red still catches the actual RED marker')
    # 7) C3 does not catch GREEN-packet referring to RED-packets in reception
    green_backref = [('packet-g', {'goal': 'Implement decide',
                                   'files_allowed': 'a.rs',
                                   'depends_on': '03a, 03b',
                                   'acceptance': 'both tests green, and each scenario '
                                                 'both RED packets are approved'})]
    expect(not any(c == 'C3' for c, _, _ in check('T', green_backref, [])),
           'C3 does not consider a GREEN packet as a RED packet referring to RED packets in acceptance')
    # 8) C3 still catches the packet declaring RED at the beginning of acceptance (packet-01)
    red_lead = [('packet-r1', {'goal': 'Create crate and falling test',
                              'files_allowed': 'a.rs',
                              'depends_on': '—',
                              'acceptance': 'RED: `! cargo test` -> exit 0'})]
    expect(not any(c == 'C3' for c, _, _ in check('T', red_lead, [])),
           'RED at the beginning of reception is recognized and removed by the fall marker')
    expect(is_red({'goal': 'Create crate and falling test',
                   'acceptance': 'RED: is collected and falls'}),
           "RED-packet without the 'RED' word in goal is recognized by the beginning of reception")
    # 8) Empty directory — not 'everything is clean', but 'there was nothing to check'
    import sys as _sys
    _saved = _sys.argv
    try:
        _sys.argv = ['plan-lint.py', '/nonexistent/milestone']
        expect(main() == 2, 'empty/non-existent directory gives exit 2, not 0')
        # Cannot check main('--self-test') from here: main calls self_test, but
        # self_test would call main — recursion until overflow.
    finally:
        _sys.argv = _saved
    # 8) C8: mirror divergence from canon — and no 'empty check'
    import tempfile as _tf
    _r = _tf.mkdtemp()
    for _tree in (CANON_PLANS, MIRROR_PLANS):
        os.makedirs(os.path.join(_r, _tree, 'M3'))
    with open(os.path.join(_r, CANON_PLANS, 'M3/packet-04.md'), 'w') as f:
        f.write('depends_on: [03a, 03b]\n')
    with open(os.path.join(_r, MIRROR_PLANS, 'M3/packet-04.md'), 'w') as f:
        f.write('depends_on: [03]\n')
    expect(any(c == 'C8' for c, _, _ in check_mirror_drift(_r)),
           'C8 catches mirror with outdated depends_on')
    with open(os.path.join(_r, MIRROR_PLANS, 'M3/packet-04.md'), 'w') as f:
        f.write('depends_on: [03a, 03b]\n')
    expect(not check_mirror_drift(_r), 'C8 is silent when mirror matches canon')
    with open(os.path.join(_r, MIRROR_PLANS, 'M3/packet-99.md'), 'w') as f:
        f.write('goal: zombie\n')
    expect(any('zombie' in m for _, _, m in check_mirror_drift(_r)),
           'C8 catches a packet that is not in the canon')
    # 8) C9: intersection of the file between milestone without declared order.
    # Positive case is mandatory: check, for which there is no test «here
    # "She triggers", indistinguishable from the check, which does not work.
    _r9 = _tf.mkdtemp()
    for _ms in ('M2', 'M4'):
        os.makedirs(os.path.join(_r9, CANON_PLANS, _ms))
    _fa = 'files_allowed: [crates/x/src/runner.rs]'
    with open(os.path.join(_r9, CANON_PLANS, 'M2/packet-09.md'), 'w') as f:
        f.write('%s\ndepends_on: [08]\n' % _fa)
    with open(os.path.join(_r9, CANON_PLANS, 'M4/packet-02.md'), 'w') as f:
        f.write('%s\ndepends_on: [01]\n' % _fa)
    expect(any(c == 'C9' for c, _, _ in check_cross_milestone_overlap(_r9)),
           'C9 catches the intersection between milestone without declared order')
    with open(os.path.join(_r9, CANON_PLANS, 'M4/packet-02.md'), 'w') as f:
        f.write('%s\ndepends_on: [01, M2-09]\n' % _fa)
    expect(not check_cross_milestone_overlap(_r9),
           'C9 is silent when the order is declared through M2-09')
    # Intersection within one milestone - is not C9's task (it is C1). The file is taken
    # separate: if it is claimed by both M2-packet and not declared in M4-02, then
    # It would be a real unordered PA between milestone, and check
    # It would be right, and the test - not.
    _fb = 'files_allowed: [crates/x/src/lifecycle.rs]'
    for _n, _d in (('07', '[06]'), ('08', '[07]')):
        with open(os.path.join(_r9, CANON_PLANS, 'M2/packet-%s.md' % _n), 'w') as f:
            f.write('%s\ndepends_on: %s\n' % (_fb, _d))
    expect(not any(c == 'C9' for c, _, _ in check_cross_milestone_overlap(_r9)),
           "C9 does not catch the intersection INSIDE milestone - it is the matter of C1")
    with open(os.path.join(_r9, CANON_PLANS, 'M4/packet-02.md'), 'w') as f:
        f.write('%s\ndepends_on: [01]\noverlap_waiver: conscious intersection\n' % _fa)
    expect(not check_cross_milestone_overlap(_r9),
           'overlap_waiver removes C9')
    # 9) C5: revoked decision, written as a live instruction - catches it
    revoked_bad = ([('packet-v', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                                  'acceptance': 'exit 0'})],
                   [('packet-v', [(9, '3. Risk: risk.unwrap_or(R0) + delta')])])
    expect(any(c == 'C5' for c, _, _ in check('T', *revoked_bad)),
           'C5 catches revoked decision as a prescription')
    # 9) C5 catches the TABULAR form: `| R3 | `L4Admin` | ...`
    #    The first version of the template required a pointer and skipped both rows
    #    of obsolete tables, which was exactly what was required.
    table_bad = ([('packet-tb', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                                 'acceptance': 'exit 0'})],
                 [('packet-tb', [(4, '| R3 | `L4Admin` | Ask | access to secrets |')])])
    expect(any(c == 'C5' for c, _, _ in check('T', *table_bad)),
           'C5 catches the tabular form R3=L4Admin (with a vertical line and backticks)')
    # 10) C5 catches the form with backticks around Ask and Deny
    ask_bad = ([('packet-ak', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                               'acceptance': 'exit 0'})],
               [('packet-ak', [(31, '3. `Ask` without confirmation = `Deny` with a reason.')])])
    expect(any(c == 'C5' for c, _, _ in check('T', *ask_bad)),
           'C5 catches the form `Ask` without confirmation = `Deny` with backticks')
    # 11) C6: example "risk + level -> verdict" with insufficient level
    lvl_bad = ([('packet-lb', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                               'acceptance': 'exit 0'})],
               [('packet-lb', [(44, '- R2 + L2 → Ask (we ask);')])])
    expect(any(c == 'C6' for c, _, _ in check('T', *lvl_bad)),
           'C6 catches R2+L2 → Ask (R2 requires L3Maintainer)')
    # 12) C6 does not trigger on correct cases — otherwise the check is useless
    lvl_ok = ([('packet-lo', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                              'acceptance': 'exit 0'})],
              [('packet-lo', [(45, '- R3 + L5 → Ask (the person decides access to secrets);'),
                              (46, '- R4 + L5 → **Ask for one action** (V1), not Deny;'),
                              (47, '- R2 + L2 → **Deny**: R2 requires L3Maintainer;'),
                              (48, '- R0 + L2 + Public + first-party binding → Allow;')])])
    expect(not any(c == 'C6' for c, _, _ in check('T', *lvl_ok)),
           'C6 is silent on correct combinations (R3+L5, R4+L5, R2+L2→Deny, R0+L2)')
    # 13) C6 does not catch CITATION of the corrected example (false positive)
    quoted = ([('packet-q', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                             'acceptance': 'exit 0'})],
              [('packet-q', [(46, 'was recorded as «R2 + L2 -> Ask», which contradicted the rule')])])
    expect(not any(c == 'C6' for c, _, _ in check('T', *quoted)),
           'C6 does not catch citation of the corrected example')
    # 14) C5: the same, but specially prohibited — it is not a violation
    revoked_ok = ([('packet-w', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                                 'acceptance': 'exit 0'})],
                  [('packet-w', [(9, 'risk.unwrap_or(R0) is prohibited: it is a defect (V2)')])])
    expect(not any(c == 'C5' for c, _, _ in check('T', *revoked_ok)),
           'C5 does not trigger on the revocation of a solution')
    # 10) C5 should not catch a live table updated by ADR-0002
    table_ok = ([('packet-t', {'goal': 'GREEN: x', 'files_allowed': 'a.rs',
                               'acceptance': 'exit 0'})],
                [('packet-t', [(4, '| R3 | `L5Owner` | Ask | irreversible leak |')])])
    expect(not any(c == 'C5' for c, _, _ in check('T', *table_ok)),
           'C5 does not trigger on the current R3=L5Owner table')

    # 15) C7 compares the document with contract.rs
    import tempfile
    tdir = tempfile.mkdtemp()
    os.makedirs(os.path.join(tdir, 'crates/stellwerk-core/src'))
    with open(os.path.join(tdir, 'crates/stellwerk-core/src/contract.rs'), 'w') as f:
        f.write('RiskClass::R0 => PolicyLevel::L0Local,\n'
                'RiskClass::R3 => PolicyLevel::L5Owner,\n')
    for _rel in TABLE_DOCS:
        _full = os.path.join(tdir, _rel)
        os.makedirs(os.path.dirname(_full), exist_ok=True)
        with open(_full, 'w') as f:
            f.write('| R0 | `L0Local` | Allow | x |\n| R3 | `L5Owner` | Ask | y |\n')
    expect(not check_risk_tables(tdir), 'C7 is silent when the document matches contract.rs')
    with open(os.path.join(tdir, TABLE_DOCS[0]), 'a') as f:
        f.write('| R3 | `L4Admin` | Ask | outdated |\n')
    expect(any(c == 'C7' for c, _, _ in check_risk_tables(tdir)),
           'C7 detects discrepancy between the document and contract.rs')
    # 16) C7 detects discrepancy between two documents
    with open(os.path.join(tdir, TABLE_DOCS[1]), 'a') as f:
        f.write('| R3 | `L4Admin` | Ask | diverges from the first |\n')
    expect(any('split' in m for _, _, m in check_risk_tables(tdir)),
           'C7 catches the discrepancy between two risk_class tables')

    print('  self-test: failures %d from %d checks' % (len(fails), len(ran)))
    return 0 if not fails else 1


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('plans', nargs='*', help='catalogs .sisyphus/plans/<M>')
    ap.add_argument('--self-test', action='store_true')
    ap.add_argument('--max-files', type=int, default=MAX_FILES_DEFAULT)
    ap.add_argument('--budget', help='ref (merge-commit) for measuring budget rows (C2)')
    ap.add_argument('--gating', action='store_true',
                    help='return code determines only C7 (verification risk_class '
                         'with contract.rs); C1-C6 remain informational')
    ap.add_argument('--root', help='repository root for canon/mirror/contract.rs')
    a = ap.parse_args()

    if a.self_test:
        return self_test()

    here = os.path.dirname(os.path.abspath(__file__))   # …/stellwerk/scripts
    root = os.path.abspath(a.root) if a.root else os.path.dirname(here)
    targets = a.plans
    if not targets:
        base = os.path.join(root, '.sisyphus', 'plans')
        if not os.path.isdir(base):
            print('plan-lint: no %s' % base, file=sys.stderr)
            return 2
        targets = []
        for d in sorted(os.listdir(base)):
            pdir = os.path.join(base, d)
            if not os.path.isdir(pdir) or d in ('_archive', '.omo') or d.startswith('.'):
                continue
            if any(re.match(r'^packet-[\w-]+\.md$', fn) for fn in os.listdir(pdir)):
                targets.append(pdir)

    total = 0
    # A package-less catalog is not "everything is clean," but "there was nothing to check,".
    # Previously, such a case was printed and gave exit 0, that is, a gate aimed at
    # incorrect path, reported success without checking any packages.
    # The same class as the vacuum PASS test.
    empty_targets = 0
    for d in targets:
        packets = load_plan(d)
        if not packets:
            print('%s: no packets' % d)
            empty_targets += 1
            continue
        bad = check(os.path.basename(d.rstrip('/')), packets, load_raw(d), a.max_files)
        name = os.path.basename(d.rstrip('/'))
        if bad:
            # In --gating mode, only C7 is returned in the code. Otherwise, the gate would have failed on
            # 16 historical violations of M0, and the table verification check itself
            # would not reach execution — that is, the gate would be dead.
            if not a.gating:
                total += len(bad)
            print('%s: %d packets, VIOLATIONS %d' % (name, len(packets), len(bad)))
            for code, pkt, msg in bad:
                print('  [%s] %s: %s' % (code, pkt, msg))
        else:
            print('%s: %d packets, no violations' % (name, len(packets)))
    if a.budget:
        mb = measure_commit(root, a.budget)
        if mb:
            if not a.gating:
                total += len(mb)
            print('BUDGET %s: violations %d' % (a.budget, len(mb)))
            for code, pkt, msg in mb:
                print('  [%s] %s: %s' % (code, pkt, msg))
        else:
            print('BUDGET %s: within the limit' % a.budget)
      # C7 — verification of the documented table with contract.rs. It is printed always,
    # even when packets are passed as explicit arguments: this is a check not of the packet, but
    # consistency of truth sources among themselves.
    if a.gating:
        c7g = check_risk_tables(root)
        if c7g:
            print('GATE: verification of risk_class with contract.rs — NO VIOLATIONS %d' % len(c7g))
            for code, where, msg in c7g:
                print('  [%s] %s: %s' % (code, where, msg))
            return 1
        print('GATE: verification of risk_class with contract.rs — matches')
        return 0
    # C8 — packet mirror. Printed next to C7 because both checks
    # answer the same question: does the visible worker's plan match
    # canon.
    c8 = check_mirror_drift(root)
    if c8:
        total += len(c8)
        print('PACKET MIRROR: divergences %d — .omo/plans IS NOT a source' % len(c8))
        for code, where, msg in c8[:12]:
            print('  [%s] %s: %s' % (code, where, msg))
        if len(c8) > 12:
            print('  ... still %d' % (len(c8) - 12))
    else:
        print('PACKET MIRROR: matches the canon')

    c9 = check_cross_milestone_overlap(root)
    if c9:
        total += len(c9)
        print('CROSS-MILESTONE INTERSECTIONS: %d — order not declared' % len(c9))
        for code, where, msg in c9[:10]:
            print('  [%s] %s: %s' % (code, where, msg))
        if len(c9) > 10:
            print('  ... still %d' % (len(c9) - 10))
    else:
        print('CROSS-MILESTONE INTERSECTIONS: order declared everywhere')

    c7 = check_risk_tables(root)
    if c7:
        total += len(c7)
        print('TABLE risk_class: VIOLATIONS %d' % len(c7))
        for code, where, msg in c7:
            print('  [%s] %s: %s' % (code, where, msg))
    else:
        print('TABLE risk_class: matches contract.rs in all three documents')
    if empty_targets:
        print('VERIFIED EMPTY DIRECTORIES: %d — their contents not verified' % empty_targets)
        return 2
    return 1 if total else 0


if __name__ == '__main__':
    sys.exit(main())
