#include "number.h"
#include <stdlib.h>
#include <unity.h>

#define SCENARIO_TEST(name) static void test_##name(void)
#define SAME(one, other) TEST_ASSERT_EQUAL_INT(other, one)

void setUp(void) {}
void tearDown(void) {}

#if defined(SUITE)
#include "scenarios.inc"

int main(void)
{
    UNITY_BEGIN();
    RUN_TEST(test_positive);
    RUN_TEST(test_negative);
    RUN_TEST(test_inside);
    RUN_TEST(test_total);
    return UNITY_END();
}
#else
static void test_passes(void) { TEST_ASSERT_EQUAL_INT(1, sign_of(3)); }

static void test_second(void)
{
    const int sign = sign_of(-3);
#ifdef ENDING
    _Exit(3);
#endif
    TEST_ASSERT_EQUAL_INT(1, sign);
}

static void test_skipped(void) { TEST_IGNORE(); }

int main(void)
{
    UNITY_BEGIN();
    RUN_TEST(test_passes);
    RUN_TEST(test_second);
    RUN_TEST(test_skipped);
    return UNITY_END();
}
#endif
