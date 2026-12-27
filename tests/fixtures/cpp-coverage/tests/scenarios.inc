// What every suite tests, by the macros each writes its framework's words in.
SCENARIO_TEST(positive) { SAME(sign_of(3), 1); }

SCENARIO_TEST(negative) { SAME(sign_of(-3), -1); }

SCENARIO_TEST(inside)
{
    SAME(is_inside(5, 1, 9), 1);
    SAME(is_inside(0, 1, 9), 0);
}

SCENARIO_TEST(total)
{
    const int numbers[] = {1, 13, 2, 40};
    SAME(total_of(numbers, 3), 3);
}

#ifdef __cplusplus
SCENARIO_TEST(larger)
{
    SAME(larger_of(1, 2), 2);
    SAME(larger_of(2.5, 1.5), 2.5);
}

SCENARIO_TEST(word) { SAME(word_of(2), "two"); }

SCENARIO_TEST(length) { SAME(length_of("a b"), 2); }
#endif
