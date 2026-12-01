"""Release notes are public: they must not name specific mods.

names() collects mod names from every Prism instance (Modrinth/packwiz index names and the display names inside the
jars); hits(text) returns the ones a text mentions. release.py refuses notes with hits.
Run alone to check text or every past release: modnames.py "notes" | modnames.py --all
"""
import glob
import json
import os
import re
import sys
import urllib.parse
import urllib.request
import zipfile

INSTANCES = os.path.join(os.environ.get('APPDATA', ''), 'PrismLauncher', 'instances')
# Mod names that are also ordinary words in Obelisk's own notes (never flagged).
COMMON = {'create', 'minecraft', 'java', 'forge', 'neoforge', 'fabric', 'quilt', 'modrinth', 'curseforge', 'prism',
          'obelisk', 'lib', 'library', 'api', 'core', 'config', 'shaders', 'night', 'noon', 'day', 'camera', 'sound',
          'zoom', 'skin', 'skins', 'storage', 'better', 'distant', 'carry', 'collective', 'controlling', 'backpacks',
          'sounds', 'platform', 'configured', 'glass', 'soft', 'bubble'}


def _jar_names(path):
    out = []
    try:
        with zipfile.ZipFile(path) as z:
            files = set(z.namelist())
            if 'fabric.mod.json' in files:
                d = json.loads(z.read('fabric.mod.json').decode('utf-8', 'replace'), strict=False)
                out += [d.get('name', ''), d.get('id', '')]
            for t in ('META-INF/neoforge.mods.toml', 'META-INF/mods.toml'):
                if t in files:
                    s = z.read(t).decode('utf-8', 'replace')
                    out += re.findall(r'^\s*displayName\s*=\s*"([^"]+)"', s, re.M)
                    out += re.findall(r'^\s*modId\s*=\s*"([^"]+)"', s, re.M)
    except Exception:
        pass
    return out


def names():
    found = set()
    for toml in glob.glob(os.path.join(INSTANCES, '*', 'minecraft', 'mods', '.index', '*.toml')):
        with open(toml, encoding='utf-8', errors='replace') as f:
            m = re.search(r'^name\s*=\s*"([^"]+)"', f.read(), re.M)
            if m:
                found.add(m.group(1))
    for jar in glob.glob(os.path.join(INSTANCES, '*', 'minecraft', 'mods', '*.jar')):
        found.update(_jar_names(jar))
    # the user's own pack names are private too
    found.update(d for d in os.listdir(INSTANCES) if not d.startswith(('UT-', '.', '_'))) if os.path.isdir(INSTANCES) else None
    clean = set()
    for n in found:
        n = re.sub(r'\s*[\(\[].*?[\)\]]', '', n).strip()  # "Foo (Fabric)" -> "Foo"
        if len(n) >= 4 and n.lower() not in COMMON and not n.lower().startswith('${'):
            clean.add(n)
    return clean


def hits(text, known=None):
    known = names() if known is None else known
    low = text.lower()
    out = []
    for n in known:
        if ' ' not in n and n.islower() and '_' not in n and '-' not in n:
            # a bare mod id: only a whole word, case-sensitive, so ids like "cull" do not hit ordinary words
            if re.search(r'(?<![\w-])' + re.escape(n) + r'(?![\w-])', text) and len(n) >= 6:
                out.append(n)
        elif re.search(r'(?<![\w])' + re.escape(n.lower()) + r'(?![\w])', low):
            out.append(n)
    return sorted(set(out), key=str.lower)


def _phrases(text):
    # Runs of Capitalised words ("Kaleidoscope End", "Just Enough Resources"); a lone word only mid-sentence.
    out = set()
    for m in re.finditer(r"(?<![\w'])([A-Z][\w'&+-]*(?:\s+(?:of|the|and|&)?\s*[A-Z][\w'&+-]*)*)", text):
        p = m.group(1).strip()
        start = text[:m.start()].rstrip()
        if ' ' not in p and (not start or start[-1] in '.!?:(\n'):
            continue
        if len(p) >= 4 and p.lower() not in COMMON:
            out.add(p)
    return out


def online_hits(text, ui=()):
    # Capitalised phrases that are the exact title of a Modrinth project, so mods not in any local pack are caught too.
    out = []
    for p in sorted(_phrases(text)):
        # single capitalised words are mostly button names ("Save", "Show"); installed mods are caught by names()
        if p.lower() in ui or ' ' not in p:
            continue
        url = 'https://api.modrinth.com/v2/search?limit=5&query=' + urllib.parse.quote(p)
        try:
            req = urllib.request.Request(url, headers={'User-Agent': 'obelisk-release-check'})
            res = json.load(urllib.request.urlopen(req, timeout=10))
        except Exception:
            continue
        if any(h.get('title', '').lower().strip() == p.lower() for h in res.get('hits', [])):
            out.append(p)
    # Same family as a hit ("Kaleidoscope Lib" next to "Kaleidoscope End"), and anything given as an example
    # ("e.g. Foo"), are mods too.
    first = {h.split()[0].lower() for h in out}
    out += [p for p in _phrases(text) if p.split()[0].lower() in first and p not in out]
    out += [m.strip() for m in re.findall(r"(?:e\.g\.|eg\.|such as|like)\s+([A-Z][\w'&+-]*(?:\s+[A-Z][\w'&+-]*)*)", text)
            if m.strip().lower() not in COMMON and m.strip() not in out]
    return out


if __name__ == '__main__':
    known = names()
    if sys.argv[1:] == ['--all']:
        here = os.path.dirname(os.path.abspath(__file__))
        for notes in sorted(glob.glob(os.path.join(here, '*', 'notes.md'))):
            with open(notes, encoding='utf-8') as f:
                h = hits(f.read(), known)
            if h:
                print(os.path.basename(os.path.dirname(notes)), ', '.join(h))
    else:
        text = ' '.join(sys.argv[1:])
        h = sorted(set(hits(text, known) + online_hits(text)), key=str.lower)
        print(', '.join(h) if h else 'OK')
        sys.exit(1 if h else 0)
