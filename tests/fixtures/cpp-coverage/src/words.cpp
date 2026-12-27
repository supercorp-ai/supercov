#include "words.hpp"
#include <stdexcept>

std::string word_of(int number)
{
    switch (number) {
    case 1:
        return "one";
    case 2:
        return "two";
    default:
        break;
    }
    return "many";
}

int length_of(const std::string &text)
{
    try {
        if (text.empty())
            throw std::invalid_argument("empty");
    } catch (const std::exception &) {
        return -1;
    }
    int length = 0;
    for (char each : text)
        length += each != ' ';
    return length;
}
