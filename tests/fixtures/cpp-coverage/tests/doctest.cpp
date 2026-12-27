#define DOCTEST_CONFIG_IMPLEMENT_WITH_MAIN
#include "number.h"
#include "words.hpp"
#include <cstdlib>
#include <doctest.h>

#define SCENARIO_TEST(name) TEST_CASE(#name)
#define SAME(one, other) REQUIRE((one) == (other))

#if defined(SUITE)
#include "scenarios.inc"

TEST_CASE("sections of one")
{
    SUBCASE("zero") { REQUIRE(sign_of(0) == 0); }
    SUBCASE("empty") { REQUIRE(length_of("") == -1); }
}
#elif defined(FAILING)
TEST_CASE("passes") { REQUIRE(sign_of(3) == 1); }
TEST_CASE("fails") { REQUIRE(sign_of(-3) == 1); }
#else
TEST_CASE("passes") { REQUIRE(sign_of(3) == 1); }
TEST_CASE("aborts")
{
    sign_of(-3);
    std::_Exit(3);
}
TEST_CASE("never") { REQUIRE(sign_of(0) == 0); }
#endif
