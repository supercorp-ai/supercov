#define BOOST_TEST_MODULE numbers
#include "number.h"
#include "words.hpp"
#include <cstdlib>
#include <boost/test/included/unit_test.hpp>

#define SCENARIO_TEST(name) BOOST_AUTO_TEST_CASE(name)
#define SAME(one, other) BOOST_TEST((one) == (other))

#if defined(SUITE)
BOOST_AUTO_TEST_SUITE(numbers)
#include "scenarios.inc"
BOOST_AUTO_TEST_SUITE_END()

// Each of what it is given is a test.
#include <boost/test/data/test_case.hpp>
BOOST_DATA_TEST_CASE(limits, boost::unit_test::data::make({0}), number)
{
    BOOST_TEST(sign_of(number) == number);
}
#elif defined(FAILING)
BOOST_AUTO_TEST_CASE(passes) { BOOST_TEST(sign_of(3) == 1); }
BOOST_AUTO_TEST_CASE(fails) { BOOST_TEST(sign_of(-3) == 1); }
boost::test_tools::assertion_result never(boost::unit_test::test_unit_id) { return false; }
BOOST_AUTO_TEST_CASE(skipped, *boost::unit_test::precondition(never)) {}
#else
BOOST_AUTO_TEST_CASE(passes) { BOOST_TEST(sign_of(3) == 1); }
BOOST_AUTO_TEST_CASE(ends)
{
    sign_of(-3);
    std::_Exit(3);
}
BOOST_AUTO_TEST_CASE(never) { BOOST_TEST(sign_of(0) == 0); }
#endif
