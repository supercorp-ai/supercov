#include "number.h"
#include "words.hpp"
#include <cstdlib>
#include <CppUTest/CommandLineTestRunner.h>
#include <CppUTest/TestHarness.h>

#define SCENARIO_TEST(name) TEST(Numbers, name)
#define SAME(one, other) CHECK((one) == (other))

TEST_GROUP(Numbers) {};

#if defined(SUITE)
#include "scenarios.inc"
#elif defined(FAILING)
TEST(Numbers, passes) { CHECK(sign_of(3) == 1); }
// Its checks pass: what it leaves behind is what fails it.
TEST(Numbers, leaks) { new char[sign_of(-3) + 9]; }
#else
TEST(Numbers, passes) { CHECK(sign_of(3) == 1); }
TEST(Numbers, ends)
{
    sign_of(-3);
    std::_Exit(3);
}
TEST(Numbers, never) { CHECK(sign_of(0) == 0); }
#endif

int main(int count, char **words) { return CommandLineTestRunner::RunAllTests(count, words); }
