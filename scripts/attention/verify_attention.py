"""Offline diagnostic using fixed examples only. No chat files or network."""
from collections import Counter
from pathlib import Path
import json
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT))
import attribution as a
from blind import withheld

# A close distractor and a different topic. No benchmark or personal examples.
CASES = (
    ('How can I change my flight date?', 'Reschedule an airline ticket', 'Change the hotel booking', 'Check battery health'),
    ('Is there a way to make a copy of the database?', 'Back up the database', 'Remove duplicate records', 'Print a shipping label'),
    ('Can I mute my notifications?', 'Silence message alerts', 'Send a group message', 'Edit a photograph'),
    ('When does the library open?', 'Library opening hours', 'Renew borrowed books', 'Prepare a meeting agenda'),
    ('Will my parcel arrive tomorrow?', 'Expected package delivery time', 'Return a damaged parcel', 'Tune a guitar'),
    ('How do I enlarge the letters on screen?', 'Increase the font size', 'Adjust screen brightness', 'Get a replacement card'),
    ('What makes the server slow?', 'Investigate server performance', 'Restart the server', 'Choose a hiking trail'),
    ('Where can I park my bike?', 'Bicycle parking locations', 'Rent a bicycle', 'Prepare a project estimate'),
    ('How do I translate this document?', 'Convert the text to another language', 'Export the document to PDF', 'Wash a wool sweater'),
    ('Where do I find the meeting recording?', 'Watch the saved video call', 'Join the next meeting', 'Pay the electricity bill'),
    ('Can I stop automatic payments?', 'Cancel recurring charges', 'Review past payments', 'Design a garden'),
    ('How do I undo my last edit?', 'Revert the most recent change', 'Show all revisions', 'Find the closest pharmacy'),
)


def challenge(embed):
    rows = []
    for query,target,near,far in CASES:
        rows.extend(([query,target,near,far],[query,near,far,target],
                     [query,near,far],[query,target,target,near]))
    results = iter(embed(rows))
    counts = Counter(cases=len(CASES))
    for _ in CASES:
        normal, moved, absent, tied = [next(results) for _ in range(4)]
        if not all((normal,moved,absent,tied)):
            raise ValueError('Unscored challenge')
        counts['raw_first'] += normal[0]>max(normal[1:])
        pick,other = a.evidence(normal,3),a.evidence(moved,3)
        decision = 'abstained' if pick is None else 'correct' if pick[0]==0 else 'wrong'
        counts[decision] += 1
        counts['order_changes'] += (pick[0] if pick else None) != ((other[0]+1)%3 if other else None)
        counts['false_links_without_target'] += a.evidence(absent,2) is not None
        counts['tie_links'] += a.evidence(tied,3) is not None
    for size in range(2,13):
        items = [f'{i+1}. See task QA-{100+i}' for i in range(size)]
        for index in range(size):
            cue = f'item {index+1}, QA-{100+index}'
            expected,masked = withheld(cue,items,'')
            counts['reference_cases'] += 1
            counts['reference_errors'] += a.reference(masked,items)!=(expected,)
        counts['group_errors'] += a.reference(f'all {size}',items)!=tuple(range(size))
        counts['ambiguous_links'] += bool(a.reference('item 1',items+items))
    return dict(counts)


def main():
    # Compile the reviewed source in a disposable directory. Only synthetic
    # rows reach the helper. No model download or user data path is needed.
    with tempfile.TemporaryDirectory() as work:
        work = Path(work)
        exe = work/'focus_embed'
        subprocess.run(['/usr/bin/clang','-fobjc-arc','-Os','-Wall','-Werror','-framework',
                        'NaturalLanguage','-framework','Foundation',str(ROOT/'focus_embed.m'),
                        '-o',str(exe)],check=True)
        def evaluate(rows):
            command = ['/usr/bin/sandbox-exec','-p','(version 1)(allow default)(deny network*)(deny file-write*)',str(exe)]
            return json.loads(subprocess.check_output(command,input=json.dumps(rows).encode(),timeout=20))
        report = challenge(evaluate)
        print(json.dumps(report,sort_keys=True))
        if any(report[k] for k in ('reference_errors','group_errors','order_changes','ambiguous_links')):
            raise SystemExit('Review structural checks')


if __name__=='__main__':
    main()
