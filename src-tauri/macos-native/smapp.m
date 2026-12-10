#import <Foundation/Foundation.h>
#import <AppKit/AppKit.h>
#import <ServiceManagement/ServiceManagement.h>

// Bridge for the SMAppService login-item API (macOS 13+).
// Rust cannot catch Objective-C exceptions, so all calls are wrapped here
// and surface as plain integer error codes:
//   0            success
//   -12500       API unavailable (macOS < 13)
//   other        NSError.code from ServiceManagement
//
// Version check uses NSAppKitVersionNumber instead of @available: the
// project's deployment target (macOS 11) predates the resolver symbol
// (__isPlatformVersionAtLeast) that @available emits, which would fail
// to link against the older libSystem.

int smapp_main_status(void) {
    if (NSAppKitVersionNumber < 1504) return -12500; // macOS 13 (Ventura) = 1504
    return (NSInteger)[SMAppService.mainAppService status];
}

int smapp_main_register(void) {
    if (NSAppKitVersionNumber < 1504) return -12500;
    NSError *error = nil;
    if ([SMAppService.mainAppService registerAndReturnError:&error]) return 0;
    return (int)error.code;
}

int smapp_main_unregister(void) {
    if (NSAppKitVersionNumber < 1504) return -12500;
    NSError *error = nil;
    if ([SMAppService.mainAppService unregisterAndReturnError:&error]) return 0;
    return (int)error.code;
}