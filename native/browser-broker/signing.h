#pragma once

#import <Foundation/Foundation.h>
#import <Security/Security.h>
#import <xpc/xpc.h>
#include <dlfcn.h>
#include <limits.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

typedef OSStatus (*CateCodeForMessage)(xpc_object_t, SecCSFlags, SecCodeRef *);

static inline CateCodeForMessage cate_code_for_message(void) {
    // Keep the development audit API out of the release binary's link requirements.
    return (CateCodeForMessage)dlsym(RTLD_DEFAULT, "SecCodeCreateWithXPCMessage");
}

static inline NSString *cate_real_path(NSString *path) {
    char resolved[PATH_MAX];
    if (!path || !realpath(path.fileSystemRepresentation, resolved)) return nil;
    return [NSFileManager.defaultManager stringWithFileSystemRepresentation:resolved
                                                                    length:strlen(resolved)];
}

static inline bool cate_private_code_path(NSString *path, mode_t kind, bool privateRoot) {
    struct stat file;
    return [cate_real_path(path) isEqualToString:path]
        && lstat(path.fileSystemRepresentation, &file) == 0
        && (file.st_mode & S_IFMT) == kind && file.st_uid == geteuid()
        && (privateRoot ? (file.st_mode & 0777) == 0700 : (file.st_mode & 0022) == 0);
}

static inline NSDictionary *cate_verified_adhoc_code(NSString *path, NSString *executable,
                                                      NSString *identifier, SecCSFlags flags) {
    SecStaticCodeRef code = NULL;
    CFDictionaryRef info = NULL;
    NSURL *url = [NSURL fileURLWithPath:path];
    bool verified = SecStaticCodeCreateWithPath((__bridge CFURLRef)url, kSecCSDefaultFlags, &code)
            == errSecSuccess
        && SecStaticCodeCheckValidity(code, kSecCSStrictValidate | flags, NULL) == errSecSuccess
        && SecCodeCopySigningInformation(code, kSecCSSigningInformation, &info) == errSecSuccess;
    if (code) CFRelease(code);
    NSDictionary *signing = CFBridgingRelease(info);
    NSNumber *attributes = signing[(__bridge NSString *)kSecCodeInfoFlags];
    NSURL *main = signing[(__bridge NSString *)kSecCodeInfoMainExecutable];
    if (!verified || ![attributes isKindOfClass:NSNumber.class]
        || !(attributes.unsignedIntValue & kSecCodeSignatureAdhoc)
        || signing[(__bridge NSString *)kSecCodeInfoTeamIdentifier]
        || ![main isKindOfClass:NSURL.class]
        || ![cate_real_path(main.path) isEqualToString:executable]
        || (identifier && ![signing[(__bridge NSString *)kSecCodeInfoIdentifier]
            isEqual:identifier])) {
        return nil;
    }
    return signing;
}

static inline NSString *cate_adhoc_requirement(NSDictionary *signing, NSString *identifier) {
    NSData *hash = signing[(__bridge NSString *)kSecCodeInfoUnique];
    if (![hash isKindOfClass:NSData.class] || hash.length != 20) return nil;
    const uint8_t *bytes = hash.bytes;
    NSMutableString *hex = [NSMutableString stringWithCapacity:2 * hash.length];
    for (NSUInteger index = 0; index < hash.length; index++) [hex appendFormat:@"%02x", bytes[index]];
    return [NSString stringWithFormat:@"identifier \"%@\" and cdhash H\"%@\"", identifier, hex];
}

static inline bool cate_verify_running_code(SecCodeRef running, NSString *requirement,
                                            NSString *executable) {
    if (!running || !requirement || !executable) return false;
    SecRequirementRef rule = NULL;
    SecStaticCodeRef code = NULL;
    CFDictionaryRef info = NULL;
    bool verified = SecRequirementCreateWithString((__bridge CFStringRef)requirement,
                                                   kSecCSDefaultFlags, &rule) == errSecSuccess
        && SecCodeCheckValidity(running, kSecCSDefaultFlags, rule) == errSecSuccess
        && SecCodeCopyStaticCode(running, kSecCSDefaultFlags, &code) == errSecSuccess
        && SecCodeCopySigningInformation(code, kSecCSDefaultFlags, &info) == errSecSuccess;
    if (rule) CFRelease(rule);
    if (code) CFRelease(code);
    NSDictionary *signing = CFBridgingRelease(info);
    NSURL *main = signing[(__bridge NSString *)kSecCodeInfoMainExecutable];
    return verified && [main isKindOfClass:NSURL.class]
        && [cate_real_path(main.path) isEqualToString:executable];
}

static inline bool cate_verify_adhoc_message(xpc_object_t message, NSString *requirement,
                                             NSString *executable) {
    CateCodeForMessage sender = cate_code_for_message();
    SecCodeRef running = NULL;
    bool verified = sender && sender(message, kSecCSDefaultFlags, &running) == errSecSuccess
        && cate_verify_running_code(running, requirement, executable);
    if (running) CFRelease(running);
    return verified;
}

static inline NSString *cate_development_peer(NSURL *application, NSString *brokerIdentifier,
                                              bool isBroker, NSString **peerExecutable) {
    NSString *root = cate_real_path(application.path);
    if (![root.lastPathComponent isEqualToString:@"Cate Dev.app"]
        || !cate_private_code_path(root, S_IFDIR, true) || !cate_code_for_message()) return nil;
    NSString *identifier = [NSBundle bundleWithPath:root].bundleIdentifier;
    NSString *prefix = @"dev.cate.development.run-";
    if (![identifier hasPrefix:prefix] || identifier.length <= prefix.length || identifier.length > 96) {
        return nil;
    }
    NSCharacterSet *foreign = [[NSCharacterSet characterSetWithCharactersInString:
        @"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-"] invertedSet];
    if ([[identifier substringFromIndex:prefix.length] rangeOfCharacterFromSet:foreign].location
            != NSNotFound) return nil;

    NSString *app = [root stringByAppendingPathComponent:@"Contents/MacOS/cate-desktop"];
    NSString *service = [root stringByAppendingPathComponent:@"Contents/XPCServices/CateBrowserBroker.xpc"];
    NSString *broker = [service stringByAppendingPathComponent:@"Contents/MacOS/cate-browser-broker"];
    NSString *pages = [root stringByAppendingPathComponent:@"Contents/Helpers/CateBrowser.app"];
    NSString *host = [pages stringByAppendingPathComponent:@"Contents/MacOS/cate-browser-host"];
    if (!cate_private_code_path(app, S_IFREG, false) || !cate_private_code_path(service, S_IFDIR, false)
        || !cate_private_code_path(broker, S_IFREG, false) || !cate_private_code_path(pages, S_IFDIR, false)
        || !cate_private_code_path(host, S_IFREG, false)) {
        return nil;
    }
    NSDictionary *appCode = cate_verified_adhoc_code(root, app, identifier, kSecCSCheckNestedCode);
    NSDictionary *plist = appCode[(__bridge NSString *)kSecCodeInfoPList];
    id marker = plist[@"CateAllowAdHocBrowserBroker"];
    if (!marker || CFGetTypeID((__bridge CFTypeRef)marker) != CFBooleanGetTypeID()
        || ![marker boolValue]) return nil;
    NSDictionary *brokerCode = cate_verified_adhoc_code(service, broker, brokerIdentifier, kSecCSDefaultFlags);
    if (!brokerCode || !cate_verified_adhoc_code(pages, host, @"com.cate.app.beta.browser", kSecCSDefaultFlags)) return nil;
    NSString *appRule = cate_adhoc_requirement(appCode, identifier);
    NSString *brokerRule = cate_adhoc_requirement(brokerCode, brokerIdentifier);
    if (!appRule || !brokerRule) return nil;

    SecCodeRef running = NULL;
    bool verified = SecCodeCopySelf(kSecCSDefaultFlags, &running) == errSecSuccess
        && cate_verify_running_code(running, isBroker ? brokerRule : appRule, isBroker ? broker : app);
    if (running) CFRelease(running);
    if (!verified) return nil;
    *peerExecutable = isBroker ? app : broker;
    return isBroker ? appRule : brokerRule;
}
