#include "number.h"

int sign_of(int number)
{
    if (number > 0)
        return 1;
    if (number < 0)
        return -1;
    return 0;
}

int is_inside(int number, int low, int high)
{
    return number >= low && number <= high;
}

int total_of(const int *numbers, int count)
{
    int total = 0;
    for (int index = 0; index < count; index++) {
        if (numbers[index] == 13 || numbers[index] == 17)
            continue;
        total += numbers[index];
    }
#ifdef NUMBERS_ARE_BIG
    if (total > 1000)
        total = 1000;
#endif
    return total;
}
