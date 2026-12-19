"""Independent reply anchors and aggregate-only comparisons. No history access."""
import re

# Require an explicit quotation or a structured artifact, not fuzzy word overlap.
ANCHOR = re.compile(
    r'`([^`\n]{5,120})`|"([^"\n]{5,120})"|“([^”\n]{5,120})”|'
    r'(?<![\w./-])([\w-]{2,}\.(?:rs|py|js|ts|md|json|sql|toml|yaml|go)|'
    r'[A-Z][A-Z0-9]{1,10}-\d{2,}|v?\d+\.\d+\.\d+)(?![\w./-])', re.I)
TOKEN = re.compile(r'\w+')


def withheld(text, lines, request, previous=()):
    """Return a line pointer and blinded follow-up, or abstain on ambiguity."""
    matches = list(ANCHOR.finditer(text))
    if len(matches) != 1:
        return None
    match = matches[0]
    cue = next(v for v in match.groups() if v)
    if not match[4] and len(TOKEN.findall(cue)) < 2:
        return None
    pattern = re.compile(r'(?<![\w/-])'+re.escape(cue)+r'(?![\w/-])', re.I)
    if pattern.search(request) or any(map(pattern.search,previous)):
        return None
    hits = [i for i,line in enumerate(lines) if pattern.search(line)]
    if len(hits)!=1:
        return None
    rest = text[:match.start()]+' '+text[match.end():]
    # Never leave an exact repeat of a withheld token in the test query.
    hidden = set(TOKEN.findall(cue.casefold()))
    masked = TOKEN.sub(lambda m: ' ' if m[0].casefold() in hidden else m[0],rest)
    return hits[0], ' '.join(masked.split())
