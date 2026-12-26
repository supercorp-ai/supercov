"""The projects of the C and C++ trial, pinned, and how each is built and tested."""

PROJECTS = {
    "fmt": {
        "repo": "fmtlib/fmt",
        "commit": "208219daff58f2a7438f6931cc2ddc358acf33ef",
        "configure": ["-DFMT_DOC=OFF"],
        "product": [r"include/fmt/", r"src/"],
        "rounds": 3,
    },
    "json": {
        "repo": "nlohmann/json",
        "commit": "55f93686c01528224f448c19128836e7df245f72",
        "configure": [
            "-DJSON_BuildTests=ON",
            "-DJSON_TestStandards=17",
            "-DJSON_FastTests=ON",
            "-DJSON_TestDataDirectory={work}/json_test_data",
        ],
        "data": ("nlohmann/json_test_data", "v3.1.0", "json_test_data"),
        "exclude": r"^(cmake_.*|download_test_data)$",
        "exclude_labels": "git_required|not_reproducible",
        "product": [r"include/nlohmann/"],
        "rounds": 1,
    },
    "leveldb": {
        "repo": "google/leveldb",
        "commit": "29465588d3dfdc80fba5e198037582b8fdb5dd60",
        "submodules": ["third_party/googletest"],
        "configure": ["-DLEVELDB_BUILD_BENCHMARKS=OFF"],
        "product": [r"(db|table|util|port|helpers/memenv|include/leveldb)/"],
        "not_product": [r"_test\.(cc|c|h)$", r"testutil\.", r"_test_helper\.h$", r"leveldbutil"],
        "rounds": 3,
    },
    "yaml-cpp": {
        "repo": "jbeder/yaml-cpp",
        "commit": "56e3bb550c91fd7005566f19c079cb7a503223cf",
        "configure": ["-DYAML_CPP_BUILD_TOOLS=OFF", "-DYAML_CPP_BUILD_TESTS=ON"],
        "product": [r"src/", r"include/yaml-cpp/"],
        "rounds": 3,
    },
    "cJSON": {
        "repo": "DaveGamble/cJSON",
        "commit": "c859b25da02955fef659d658b8f324b5cde87be3",
        "configure": ["-DENABLE_CJSON_UTILS=ON", "-DCMAKE_POLICY_VERSION_MINIMUM=3.5"],
        "product": [r"cJSON(_Utils)?\.[ch]$"],
        "rounds": 5,
    },
    "CLI11": {
        "repo": "CLIUtils/CLI11",
        "commit": "cbd58a3696887b34c70949aef21a71735a0c2ad5",
        "configure": ["-DCLI11_BUILD_EXAMPLES=OFF", "-DCLI11_BUILD_DOCS=OFF"],
        "product": [r"include/CLI/"],
        "rounds": 3,
    },
}
