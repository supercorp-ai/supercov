project('numbers', 'c', 'cpp', default_options: ['cpp_std=c++17'])
numbers = static_library('numbers', 'src/number.c', 'src/words.cpp',
  include_directories: 'include',
  c_args: get_option('checked') ? ['-Wall', '-Wextra', '-Werror'] : [])
program = executable('program', 'tests/program.cpp',
  include_directories: 'include', link_with: numbers)
foreach name : ['positive', 'negative', 'inside', 'total', 'larger', 'word']
  test(name, program, args: [name])
endforeach
