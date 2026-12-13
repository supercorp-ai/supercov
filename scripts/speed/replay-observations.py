import sys,json,gzip
with gzip.open(sys.argv[1]) as archive:
    assert archive.readline()==b'SUPERCOV-EVIDENCE-3\n'
    while length:=archive.read(4):
        header=json.loads(archive.read(int.from_bytes(length,'big')))
        content=archive.read(header['bytes'])
        if header['path'].endswith('.mcdc.jsonl'):
            sys.stdout.buffer.write(content)
            if not content.endswith(b'\n'):
                sys.stdout.buffer.write(b'\n')
