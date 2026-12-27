#include "number.h"
#include "words.hpp"
#include <cstring>

// A test with no framework: its argument says what it tests.
int main(int count, char **arguments)
{
    const char *name = count > 1 ? arguments[1] : "";
    const auto is = [&](const char *other) { return !std::strcmp(name, other); };
    if (is("positive"))
        return sign_of(3) != 1;
    if (is("negative"))
        return sign_of(-3) != -1;
    if (is("inside"))
        return !is_inside(5, 1, 9) || is_inside(0, 1, 9);
    if (is("larger"))
        return larger_of(1, 2) != 2 || larger_of(2.5, 1.5) != 2.5;
    if (is("word"))
        return word_of(2) != "two" || length_of("a b") != 2;
    const int numbers[] = {1, 13, 2, 40};
    return total_of(numbers, 3) != 3;
}
