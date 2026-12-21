// Read-only macOS Anti-Disconnect & Keep-Awake session guard.
// Prevents macOS App Nap, idle system sleep, and Wi-Fi power-save throttling while
// Warcraft III is running so Battle.net sessions do not drop unexpectedly.
#import <Foundation/Foundation.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#include <stdint.h>

static IOPMAssertionID g_sleep_assertion = 0;
static id<NSObject> g_activity_token = nil;
static BOOL g_guard_active = NO;

void menubar_set_session_guard(int32_t active) {
    BOOL want = (active != 0);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (want == g_guard_active) {
            return;
        }
        if (want) {
            if (g_sleep_assertion == 0) {
                CFStringRef reason = CFSTR("ordr_helper_mac: Warcraft III game session anti-disconnect guard");
                IOPMAssertionID aid = 0;
                IOReturn kr = IOPMAssertionCreateWithName(
                    kIOPMAssertionTypePreventUserIdleSystemSleep,
                    kIOPMAssertionLevelOn,
                    reason,
                    &aid
                );
                if (kr == kIOReturnSuccess) {
                    g_sleep_assertion = aid;
                }
            }
            if (!g_activity_token) {
                NSActivityOptions opts = NSActivityUserInitiated
                                       | NSActivityLatencyCritical
                                       | NSActivityIdleSystemSleepDisabled;
                g_activity_token = [[NSProcessInfo processInfo]
                    beginActivityWithOptions:opts
                                      reason:@"Warcraft III ORDR live session keep-awake"];
            }
            g_guard_active = YES;
        } else {
            if (g_sleep_assertion != 0) {
                IOPMAssertionRelease(g_sleep_assertion);
                g_sleep_assertion = 0;
            }
            if (g_activity_token) {
                [[NSProcessInfo processInfo] endActivity:g_activity_token];
                g_activity_token = nil;
            }
            g_guard_active = NO;
        }
    });
}
