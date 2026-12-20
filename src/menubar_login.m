#import <ServiceManagement/ServiceManagement.h>

#import "menubar_internal.h"

// Preferred: a LaunchAgent plist shipped inside the app bundle
// (Contents/Library/LaunchAgents, see bundle.sh), registered through SMAppService. launchd
// resolves `BundleProgram` relative to wherever the app currently lives, so moving the app
// does not break login launch, and it shows up in System Settings → Login Items.
//
// Fallback (app run outside a bundle, or SMAppService refuses): the v0.3.0 behaviour, a plist
// in ~/Library/LaunchAgents with the absolute executable path.

static NSString *const kBundledAgentPlistName = @"com.ordrhelper.mac.agent.plist";
static NSString *const kLegacyAgentLabel = @"com.ordrhelper.mac";
static NSString *const kLegacyAgentRelPath = @"Library/LaunchAgents/com.ordrhelper.mac.plist";
static NSString *const kOldestAgentRelPath = @"Library/LaunchAgents/gg.tmo.mac.plist";

static NSString *legacy_agent_path(void) {
    return [NSHomeDirectory() stringByAppendingPathComponent:kLegacyAgentRelPath];
}

static SMAppService *bundled_agent_service(void) {
    NSString *plist = [[[[NSBundle mainBundle] bundlePath]
        stringByAppendingPathComponent:@"Contents/Library/LaunchAgents"]
        stringByAppendingPathComponent:kBundledAgentPlistName];
    if (![[NSFileManager defaultManager] fileExistsAtPath:plist]) {
        return nil;
    }
    return [SMAppService agentServiceWithPlistName:kBundledAgentPlistName];
}

static BOOL service_is_on(SMAppService *svc) {
    if (!svc) return NO;
    SMAppServiceStatus st = svc.status;
    return st == SMAppServiceStatusEnabled || st == SMAppServiceStatusRequiresApproval;
}

static BOOL remove_file_if_present(NSString *path) {
    NSFileManager *fm = [NSFileManager defaultManager];
    if (![fm fileExistsAtPath:path]) return YES;
    return [fm removeItemAtPath:path error:nil];
}

static BOOL write_legacy_agent(void) {
    NSFileManager *fm = [NSFileManager defaultManager];
    NSString *plistPath = legacy_agent_path();
    NSString *execPath = [[NSBundle mainBundle] executablePath];
    if (!execPath || execPath.length == 0) {
        execPath = [[[NSProcessInfo processInfo] arguments] firstObject];
    }
    if (!execPath || execPath.length == 0) {
        return NO;
    }

    NSString *agentsDir = [plistPath stringByDeletingLastPathComponent];
    [fm createDirectoryAtPath:agentsDir withIntermediateDirectories:YES attributes:nil error:nil];

    NSDictionary *plistDict = @{
        @"Label" : kLegacyAgentLabel,
        @"ProgramArguments" : @[ execPath, @"--background" ],
        @"RunAtLoad" : @YES,
        @"KeepAlive" : @NO,
        @"ProcessType" : @"Interactive",
    };
    NSError *err = nil;
    NSData *xmlData = [NSPropertyListSerialization dataWithPropertyList:plistDict
                                                                 format:NSPropertyListXMLFormat_v1_0
                                                                options:0
                                                                  error:&err];
    if (!xmlData || err) {
        return NO;
    }
    return [xmlData writeToFile:plistPath atomically:YES];
}

BOOL is_login_item_installed(void) {
    if (service_is_on(bundled_agent_service())) {
        return YES;
    }
    return [[NSFileManager defaultManager] fileExistsAtPath:legacy_agent_path()];
}

BOOL login_item_requires_approval(void) {
    SMAppService *svc = bundled_agent_service();
    return svc && svc.status == SMAppServiceStatusRequiresApproval;
}

BOOL set_login_item_enabled(BOOL enabled, BOOL interactive) {
    remove_file_if_present([NSHomeDirectory() stringByAppendingPathComponent:kOldestAgentRelPath]);
    SMAppService *svc = bundled_agent_service();

    if (!enabled) {
        BOOL ok = YES;
        if (service_is_on(svc)) {
            NSError *err = nil;
            if (![svc unregisterAndReturnError:&err]) {
                NSLog(@"[ordr_helper_mac] SMAppService unregister failed: %@", err);
                ok = NO;
            }
        }
        if (!remove_file_if_present(legacy_agent_path())) {
            ok = NO;
        }
        return ok;
    }

    if (svc) {
        if (!service_is_on(svc)) {
            NSError *err = nil;
            if (![svc registerAndReturnError:&err] && !service_is_on(svc)) {
                NSLog(@"[ordr_helper_mac] SMAppService register failed, using legacy LaunchAgent: %@", err);
                return write_legacy_agent();
            }
        }
        // Registered: drop the legacy absolute-path agent so the app is not launched twice.
        remove_file_if_present(legacy_agent_path());
        if (interactive && svc.status == SMAppServiceStatusRequiresApproval) {
            [SMAppService openSystemSettingsLoginItems];
        }
        return YES;
    }

    return write_legacy_agent();
}
