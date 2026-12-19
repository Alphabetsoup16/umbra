"""Offline challengers. Only unresolved turns enter, and no match changes a label."""
import re

NUMBERS = 'one two three four five six seven eight nine ten eleven twelve'.split()
ORDINALS = 'first second third fourth fifth sixth seventh eighth ninth tenth eleventh twelfth'.split()
NUMBER = dict(zip(NUMBERS, range(1,13))) | dict(zip(ORDINALS, range(1,13)))
NUM = r'(?:[1-9]|1[0-2]|'+'|'.join(NUMBERS)+')'
ORD = '(?:'+'|'.join(ORDINALS)+')'
REF = re.compile(rf'(?<!\w)(?:all\s+{NUM}|both|(?:option|item|point|step|number)\s+{NUM}|(?:the\s+){ORD})(?![\w-]|\.\d)')
MARKER = re.compile(r'^(?:(\d{1,3})[.)]|([-*+•]))\s+\S')
VETO = re.compile(r"""\b(?:not|except|exclude|skip|without|either|instead|neither|or|unless|only if|ignore|previous|earlier|prior)\b|n['’]t\b|["`“”]""")


def listing(lines):
    """One contiguous list or one series of numbered headings in the current reply."""
    if any(s.startswith(('```','~~~','>')) for s in lines):
        return ()
    normalized = [re.sub(r'^\*\*(\d+[.)])\*\*',r'\1',s) for s in lines]
    heads = [(i,m) for i,s in enumerate(normalized)
             if (m:=re.match(r'^(#{1,6})\s+(?:\*\*)?(\d{1,3})[.)]\s+\S',s))]
    if heads:
        if not 2 <= len(heads) <= 12 or any(
                m[1]!=heads[0][1][1] or m[2]!=str(pos+1) for pos,(_,m) in enumerate(heads)):
            return ()
        # Reject competing numbered lists at any other level.
        if any(MARKER.match(s) for s in normalized):
            return ()
        return tuple(i for i,_ in heads)
    pairs = [(i,m) for i,s in enumerate(normalized) if (m:=MARKER.match(s))]
    if not 2 <= len(pairs) <= 12:
        return ()
    for pos,(i,m) in enumerate(pairs):
        if i != pairs[0][0]+pos or m[2]!=pairs[0][1][2] or (m[1] and m[1]!=str(pos+1)):
            return ()
    return tuple(i for i,_ in pairs)


def reference(text, lines):
    """None means no structural cue. Empty tuple means ambiguous, never fall through."""
    text = text.casefold()
    refs = list(REF.finditer(text))
    if not refs:
        # A bare issue number, version, or range cannot identify a list.
        return () if re.search(r'#\d|\ball\s+\d+|\b(?:option|point|step|item)\s+\d+',text) else None
    if len(refs)!=1 or VETO.search(text) or re.search(r'#\d',text):
        return ()
    ref = refs[0]
    if re.search(r'\b(?:part|chapter|version|issue|file|release)\s*$',text[:ref.start()]):
        return ()
    rest = text[ref.end():].strip(' ,.!?')
    # A trailing noun may name a different set, e.g. "all three servers".
    if rest and not re.match(r'^(?:options?|items?|points?|steps?|ones?|together|please|and|then|for|with|but|keep|now)\b',rest):
        return ()
    if re.search(rf'\b(?:and|through|to)\s+#?(?:{NUM}|{ORD})\b|\d\s*[-–,]\s*\d',text):
        return ()
    indices = listing(lines)
    token = ref[0].split()[-1]
    n = int(token) if token.isdigit() else NUMBER.get(token,2)
    if ref[0].split()[0] in ('both','all'):
        return indices if len(indices)==n else ()
    return indices[n-1:n] if n else ()


def evidence(scores, size):
    """Best current candidate must stand out from all alternatives."""
    if not scores or size < 2:
        return None
    i = max(range(len(scores)),key=scores.__getitem__)
    if i>=size:
        return None
    gap = scores[i] - max(scores[:i]+scores[i+1:])
    # Use the weaker of absolute evidence and separation above its floor.
    strength = min(scores[i] - .50, gap - .08)
    return (i,strength) if strength>=0 else None
