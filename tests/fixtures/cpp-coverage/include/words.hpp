#pragma once // What main() tests, in words.
#include <string>

std::string word_of(int number);
int length_of(const std::string &text);

template <typename Number> Number larger_of(Number one, Number other)
{
    if (one < other)
        return other;
    return one;
}
