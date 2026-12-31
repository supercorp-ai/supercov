"""Insert one lazy marker per disputed statement in the pinned Swift package."""
from pathlib import Path
import json
import sys

source = Path(sys.argv[1])
places = [
  [
    "Sources/DequeModule/RigidDeque/RigidDeque+ContainerOperations.swift",
    87
  ],
  [
    "Sources/DequeModule/RigidDeque/RigidDeque+ContainerOperations.swift",
    88
  ],
  [
    "Sources/DequeModule/RigidDeque/RigidDeque+ContainerOperations.swift",
    89
  ],
  [
    "Sources/DequeModule/RigidDeque/RigidDeque+ContainerOperations.swift",
    90
  ],
  [
    "Sources/DequeModule/RigidDeque/RigidDeque+ContainerOperations.swift",
    92
  ],
  [
    "Sources/DequeModule/RigidDeque/RigidDeque+Initializers.swift",
    139
  ],
  [
    "Sources/DequeModule/RigidDeque/RigidDeque+Initializers.swift",
    140
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural mapValues.swift",
    55
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural mapValues.swift",
    56
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural mapValues.swift",
    57
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural union.swift",
    72
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural union.swift",
    146
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural union.swift",
    147
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural union.swift",
    149
  ],
  [
    "Sources/HashTreeCollections/HashNode/_HashNode+Structural union.swift",
    150
  ],
  [
    "Sources/HashTreeCollections/TreeDictionary/TreeDictionary.swift",
    478
  ],
  [
    "Sources/HashTreeCollections/TreeDictionary/TreeDictionary.swift",
    479
  ],
  [
    "Sources/HashTreeCollections/TreeDictionary/TreeDictionary.swift",
    480
  ],
  [
    "Sources/HashTreeCollections/TreeDictionary/TreeDictionary.swift",
    481
  ],
  [
    "Sources/HashTreeCollections/TreeDictionary/TreeDictionary.swift",
    484
  ],
  [
    "Sources/HashTreeCollections/TreeDictionary/TreeDictionary.swift",
    485
  ],
  [
    "Sources/HashTreeCollections/TreeSet/TreeSet+Collection.swift",
    309
  ],
  [
    "Sources/HashTreeCollections/TreeSet/TreeSet+Collection.swift",
    310
  ],
  [
    "Sources/OrderedCollections/HashTable/_HashTable+UnsafeHandle.swift",
    88
  ],
  [
    "Sources/RopeModule/BigString/Conformances/BigString+Comparable.swift",
    40
  ],
  [
    "Sources/RopeModule/BigString/Conformances/BigString+RangeReplaceableCollection.swift",
    95
  ],
  [
    "Sources/RopeModule/BigString/Conformances/BigString+RangeReplaceableCollection.swift",
    96
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Initializers.swift",
    53
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Initializers.swift",
    54
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Initializers.swift",
    65
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Initializers.swift",
    69
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Initializers.swift",
    70
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Initializers.swift",
    71
  ],
  [
    "Sources/RopeModule/BigString/Views/BigSubstring+UnicodeScalarView.swift",
    59
  ],
  [
    "Sources/RopeModule/BigString/Views/BigSubstring+UnicodeScalarView.swift",
    60
  ],
  [
    "Sources/RopeModule/BigString/Views/BigSubstring.swift",
    137
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    97
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    98
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    99
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    104
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    148
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    405
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    406
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    521
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    522
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    523
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    525
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    527
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    597
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    598
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    599
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    604
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    605
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    606
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    607
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    608
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    609
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    610
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    611
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    614
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    615
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+_Node.swift",
    617
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    42
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    43
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    44
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    45
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    48
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Index.swift",
    69
  ],
  [
    "Sources/HashTreeCollections/HashNode/_Hash.swift",
    23
  ],
  [
    "Sources/DequeModule/_UnsafeDequeHandle.swift",
    709
  ],
  [
    "Sources/OrderedCollections/HashTable/_HashTable+UnsafeHandle.swift",
    217
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Counts.swift",
    142
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Counts.swift",
    143
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Splitting.swift",
    78
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Splitting.swift",
    79
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Splitting.swift",
    80
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Splitting.swift",
    125
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Splitting.swift",
    126
  ],
  [
    "Sources/RopeModule/BigString/Chunk/BigString+Chunk+Splitting.swift",
    127
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    45
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    46
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    47
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    48
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    50
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    53
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    54
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    55
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    56
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    61
  ],
  [
    "Sources/RopeModule/BigString/Operations/BigString+Managing Breaks.swift",
    62
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    102
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    141
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    142
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    143
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    147
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    150
  ],
  [
    "Sources/RopeModule/Rope/Basics/Rope+Builder.swift",
    153
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+Extract.swift",
    81
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+Extract.swift",
    83
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    29
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    33
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    81
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    82
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    83
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    84
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    85
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    86
  ],
  [
    "Sources/RopeModule/Rope/Operations/Rope+ForEachWhile.swift",
    90
  ],
  [
    "Sources/RopeModule/Utilities/_CharacterRecognizer.swift",
    96
  ],
  [
    "Sources/RopeModule/Utilities/_CharacterRecognizer.swift",
    97
  ],
  [
    "Sources/RopeModule/Utilities/_CharacterRecognizer.swift",
    99
  ],
  [
    "Sources/RopeModule/Utilities/_CharacterRecognizer.swift",
    100
  ],
  [
    "Sources/RopeModule/Utilities/_CharacterRecognizer.swift",
    101
  ]
]
edits = {}
declarations = {}
for key, (name, number) in enumerate(places):
    if key >= 71: key += 2
    path = source / name
    lines = edits.setdefault(path, path.read_text().splitlines())
    index = number - 1
    line = lines[index]
    tag = f"__scCheckBody{key}"
    marker = f"_ = {tag}; "
    declarations.setdefault(path, ["import Glibc"]).append(f'@usableFromInline internal let {tag}: Void = {{ _ = Glibc.mkdir("/tmp/sc-visited/{key}", 0o700) }}()')
    if key in (21, 25, 27, 33, 36, 43, 48, 51, 110):
        assert line.endswith("{")
        lines[index] = line + " " + marker
    elif key in (20, 22, 58, 60):
        lines[index] = marker + "return " + line.strip()
    elif key == 10:
        lines[index] = line.replace("node.read { ", "node.read { " + marker + "return ")
    elif key == 40:
        # Keep marker 40 on the return. The guard and the closure share its line.
        for extra in (71, 72):
            declarations[path].append(f'@usableFromInline internal let __scCheckBody{extra}: Void = {{ _ = Glibc.mkdir("/tmp/sc-visited/{extra}", 0o700) }}()')
        assert line.strip() == "guard leaf.forEachWhile({ body($0, nil) }) else { return false }"
        lines[index] = "_ = __scCheckBody71; guard leaf.forEachWhile({ _ = __scCheckBody72; return body($0, nil) }) else { " + marker + "return false }"
    elif key in (23, 24, 35):
        assert "return false" in line
        lines[index] = line.replace("return false",marker + "return false")
    else:
        lines[index] = marker + line.strip()
    assert marker in lines[index]
for path, lines in edits.items():
    path.write_text(chr(10).join(lines + declarations[path]) + chr(10))
