#include "number.h"
#include "words.hpp"
#include <cstdlib>
#include <gtest/gtest.h>

#define SCENARIO_TEST(name) TEST(Numbers, name)
#define SAME(one, other) EXPECT_EQ(one, other)

#if defined(SUITE)
#include "scenarios.inc"

// What a child process runs is the test's that started it.
TEST(NumbersDeathTest, ends) { EXPECT_DEATH(std::exit(sign_of(0) + 1), ""); }
#elif defined(FAILING)
TEST(Failing, passes) { EXPECT_EQ(sign_of(3), 1); }
TEST(Failing, fails) { EXPECT_EQ(sign_of(-3), 1); }
#ifdef GTEST_SKIP
TEST(Failing, skipped) { GTEST_SKIP(); }
#endif
#else
TEST(Ending, passes) { EXPECT_EQ(sign_of(3), 1); }
TEST(Ending, aborts)
{
    sign_of(-3);
    std::abort();
}
TEST(Ending, never) { EXPECT_EQ(sign_of(0), 0); }
#endif
