"""tests.py <folder> <marker>: the tests the build's own reports name, of the
reports newer than the marker: how many ran, were skipped and failed."""
import os, sys
import xml.etree.ElementTree as E
root, marker = sys.argv[1:3]
since = os.path.getmtime(marker)
ran, skipped, failed, names = 0, 0, 0, set()
for folder, folders, files in os.walk(root, followlinks=False):
    folders[:] = [f for f in folders if f not in ('.git', 'node_modules') and not (folder == root and f == '.supercov' and len(sys.argv) < 4)]
    parts = folder.split(os.sep)
    if 'test-results' not in parts and 'surefire-reports' not in parts and 'failsafe-reports' not in parts: continue
    for file in files:
        path = os.path.join(folder, file)
        if not (file.startswith('TEST-') and file.endswith('.xml')) or os.path.getmtime(path) < since: continue
        try: suite = E.parse(path).getroot()
        except E.ParseError as error: print('unread', path, error); continue
        for case in suite.iter('testcase'):
            if case.find('skipped') is not None: skipped += 1; continue
            ran += 1; names.add((case.get('classname'), case.get('name')))
            if case.find('failure') is not None or case.find('error') is not None: failed += 1
print(f'{ran} ran ({len(names)} names), {skipped} skipped, {failed} failed')
