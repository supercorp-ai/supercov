/* Appended to the test files: tells the runtime when each test starts and ends */
#ifndef SC_HOOK_H
#define SC_HOOK_H
#ifdef __cplusplus

#if defined(GTEST_TEST)
namespace {
struct ScGoogleTest : ::testing::EmptyTestEventListener {
    static ::std::string full(const ::testing::TestInfo &t) { return ::std::string(t.test_case_name()) + "." + t.name(); }
    const char *suite = "";
    const int owner = __sc_getpid(); /* a death test's child reports to its parent */
    void OnTestCaseStart(const ::testing::TestCase &c) override {
        __sc_begin(suite);
        suite = c.name();
    }
    void OnTestStart(const ::testing::TestInfo &) override { __sc_begin(suite); }
    void OnTestEnd(const ::testing::TestInfo &t) override { __sc_end(full(t).c_str()); }
    void OnTestPartResult(const ::testing::TestPartResult &r) override {
        if (r.failed() && owner == __sc_getpid()) __sc_failed();
    }
    void OnTestCaseEnd(const ::testing::TestCase &) override {
        __sc_begin(suite);
        suite = "";
    }
};
const int sc_google_test = __sc_once(1) ? (::testing::UnitTest::GetInstance()->listeners().Append(new ScGoogleTest), 1) : 0;
}

#elif defined(CATCH_TEST_MACROS_HPP_INCLUDED)
#include <catch2/reporters/catch_reporter_event_listener.hpp>
#include <catch2/reporters/catch_reporter_registrars.hpp>
#include <catch2/catch_test_case_info.hpp>
namespace {
struct ScCatch : Catch::EventListenerBase {
    using Catch::EventListenerBase::EventListenerBase;
    bool strict = true;
    void testCaseStarting(Catch::TestCaseInfo const &t) override {
        strict = !t.okToFail() && !t.expectedToFail();
        __sc_begin("");
    }
    void assertionEnded(Catch::AssertionStats const &s) override {
        if (strict && !s.assertionResult.isOk()) __sc_failed();
    }
    void testCaseEnded(Catch::TestCaseStats const &s) override {
        if (s.totals.testCases.failed) __sc_failed();
        __sc_end(s.testInfo->name.c_str());
    }
};
const int sc_catch = __sc_once(2) ? (new Catch::ListenerRegistrar<ScCatch>(Catch::StringRef("supercov")), 1) : 0;
}

#elif defined(DOCTEST_VERSION)
namespace {
struct ScDoctest : doctest::IReporter {
    const doctest::TestCaseData *test = nullptr;
    explicit ScDoctest(const doctest::ContextOptions &) {}
    void report_query(const doctest::QueryData &) override {}
    void test_run_start() override {}
    void test_run_end(const doctest::TestRunStats &) override {}
    void test_case_start(const doctest::TestCaseData &t) override {
        test = &t;
        __sc_begin("");
    }
    void test_case_reenter(const doctest::TestCaseData &) override {}
    void test_case_end(const doctest::CurrentTestCaseStats &s) override {
        if (s.failure_flags && !s.testCaseSuccess) __sc_failed();
        if (test) __sc_end(test->m_name);
    }
    void test_case_exception(const doctest::TestCaseException &) override {}
    void subcase_start(const doctest::SubcaseSignature &) override {}
    void subcase_end() override {}
    void log_assert(const doctest::AssertData &a) override {
        if (a.m_failed && !(a.m_at & doctest::assertType::is_warn) && test && !test->m_may_fail && !test->m_should_fail && !test->m_expected_failures)
            __sc_failed();
    }
    void log_message(const doctest::MessageData &) override {}
    void test_case_skipped(const doctest::TestCaseData &) override {}
};
const int sc_doctest = __sc_once(3) ? (doctest::registerReporter<ScDoctest>("supercov", 1, false), 1) : 0;
}
#endif

#else /* C */

#if !defined(SC_UNITY_SELF)
#undef UnityDefaultTestRun
#if defined(UNITY_INTERNALS_H)
extern void UnityDefaultTestRun(UnityTestFunction test, const char *name, const int line);
/* Unity has no filter of its own: the names to run come one per line in SC_TESTS */
static void __sc_unity(void (*test)(void), const char *name, const int line) {
    const char *only = __sc_getenv("SC_TESTS");
    unsigned n = __sc_length(name);
    if (only) {
        int found = 0;
        while (*only && !found) {
            unsigned k = 0;
            while (only[k] && only[k] != '\n') k++;
            if (k == n) {
                unsigned j = 0;
                while (j < n && only[j] == name[j]) j++;
                found = j == n;
            }
            only += k;
            if (*only) only++;
        }
        if (!found) return;
    }
    __sc_s[4] = 4;
    __sc_begin("");
    UnityDefaultTestRun(test, name, line);
    if (Unity.TestFailures) __sc_failed();
    __sc_end(name);
}
#endif
#endif
#endif
#endif
