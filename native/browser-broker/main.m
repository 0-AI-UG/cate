#import <Foundation/Foundation.h>
#import <Security/Security.h>
#import <xpc/xpc.h>
#include "client.h"
#include "signing.h"
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <mach/mach.h>
#include <signal.h>
#include <spawn.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

static NSString *const brokerID = @"com.cate.app.browser-broker";
static NSString *const appID = @"com.cate.app";
static NSString *peerRequirement;
static NSString *peerExecutable;
static NSString *browserHost;
static dispatch_queue_t launchQueue;
static bool launchDisabled;

static NSString *application_requirement(NSString *identifier, NSString *team) {
    return [NSString stringWithFormat:
        @"anchor apple generic and identifier \"%@\" and certificate leaf[subject.OU] = \"%@\"",
        identifier, team];
}

static bool verify_bundle(NSURL *bundle, NSString *requirement) {
    SecStaticCodeRef code = NULL;
    SecRequirementRef rule = NULL;
    bool valid = SecRequirementCreateWithString((__bridge CFStringRef)requirement,
                                                kSecCSDefaultFlags, &rule) == errSecSuccess
        && SecStaticCodeCreateWithPath((__bridge CFURLRef)bundle, kSecCSDefaultFlags, &code)
            == errSecSuccess
        && SecStaticCodeCheckValidity(code, kSecCSDefaultFlags, rule) == errSecSuccess;
    if (code) CFRelease(code);
    if (rule) CFRelease(rule);
    return valid;
}

static NSString *verified_team(NSURL *service) {
    SecStaticCodeRef code = NULL;
    CFDictionaryRef info = NULL;
    bool found = SecStaticCodeCreateWithPath((__bridge CFURLRef)service, kSecCSDefaultFlags, &code)
            == errSecSuccess
        && SecCodeCopySigningInformation(code, kSecCSSigningInformation, &info) == errSecSuccess;
    if (code) CFRelease(code);
    NSDictionary *signing = CFBridgingRelease(info);
    NSString *team = found ? signing[(__bridge NSString *)kSecCodeInfoTeamIdentifier] : nil;
    if (![team isKindOfClass:NSString.class] || team.length != 10
        || [team rangeOfCharacterFromSet:[[NSCharacterSet characterSetWithCharactersInString:
            @"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"] invertedSet]].location != NSNotFound) {
        return nil;
    }
    return verify_bundle(service, application_requirement(brokerID, team)) ? team : nil;
}

static bool configure(void) {
    NSBundle *service = NSBundle.mainBundle;
    NSURL *services = [service.bundleURL URLByDeletingLastPathComponent];
    NSURL *contents = [services URLByDeletingLastPathComponent];
    NSURL *application = [contents URLByDeletingLastPathComponent];
    if (![service.bundleIdentifier isEqualToString:brokerID]
        || ![services.lastPathComponent isEqualToString:@"XPCServices"]
        || ![contents.lastPathComponent isEqualToString:@"Contents"]
        || ![application.pathExtension isEqualToString:@"app"]) {
        return false;
    }
    NSString *team = verified_team(service.bundleURL);
    if (team) {
        peerRequirement = application_requirement(appID, team);
        if (!verify_bundle(application, peerRequirement)) return false;
    } else {
        NSString *executable = nil;
        peerRequirement = cate_development_peer(application, brokerID, true, &executable);
        if (!peerRequirement) return false;
        peerExecutable = executable;
    }
    browserHost = [contents.path stringByAppendingPathComponent:@"MacOS/cate-browser-host"];
    struct stat file;
    return lstat(browserHost.fileSystemRepresentation, &file) == 0 && S_ISREG(file.st_mode)
        && (file.st_mode & (S_IXUSR | S_IXGRP | S_IXOTH)) != 0;
}

static bool absolute_path(const char *path) {
    if (!path || path[0] != '/' || path[1] == '\0') return false;
    for (const char *part = path + 1; part; ) {
        const char *next = strchr(part, '/');
        size_t length = next ? (size_t)(next - part) : strlen(part);
        if (length == 0 || (length == 1 && part[0] == '.')
            || (length == 2 && part[0] == '.' && part[1] == '.')) {
            return false;
        }
        part = next ? next + 1 : NULL;
    }
    return true;
}

static int private_profile(const char *path) {
    int fd = open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return -1;
    struct stat directory;
    if (fstat(fd, &directory) == 0 && directory.st_uid == geteuid()
            && (directory.st_mode & 0777) == 0700) {
        return fd;
    }
    close(fd);
    errno = EACCES;
    return -1;
}

// Everything a browser host can reach. It has the system, installed fonts, its
// own program and resources, its profile and its private connector. It cannot
// read the person's files, start another program or open another connection.
static const char hostPolicy[] =
    "(version 1)\n"
    "(deny default)\n"
    "(import \"system.sb\")\n"
    "(allow process-exec file-read* (literal (param \"HOST\")))\n"
    "(allow file-read* (subpath \"/Library/Fonts\"))\n"
    "(allow mach-lookup (global-name \"com.apple.fonts\")"
    " (global-name \"com.apple.FontObjectsServer\"))\n"
    "(allow iokit-open (iokit-user-client-class \"IOSurfaceRootUserClient\"))\n"
    "(allow file-read-metadata (path-ancestors (param \"HOST\"))"
    " (path-ancestors (param \"PROFILE\")))\n"
    "(allow file-read* file-write* (subpath (param \"PROFILE\")))\n"
    "(if (param \"PDF\") (allow file-read* (subpath (param \"PDF\"))))\n"
    "(if (param \"PDF\") (allow file-read-metadata (path-ancestors (param \"PDF\"))))\n"
    "(if (param \"DIAGRAMS\") (allow file-read* (subpath (param \"DIAGRAMS\"))))\n"
    "(if (param \"DIAGRAMS\")"
    " (allow file-read-metadata (path-ancestors (param \"DIAGRAMS\"))))\n"
    "(if (param \"PORT\") (allow network-outbound"
    " (remote tcp (string-append \"localhost:\" (param \"PORT\")))))\n";

// The sandbox compares resolved paths.
static NSString *resolved_parameter(const char *name, const char *path) {
    char resolved[PATH_MAX];
    if (!realpath(path, resolved)) return nil;
    NSString *text = [NSString stringWithUTF8String:resolved];
    return text ? [NSString stringWithFormat:@"%s=%@", name, text] : nil;
}

// The command that starts a host inside its sandbox, or nil for a missing path.
static NSArray<NSString *> *confined_command(NSString *host, const char *profile, const char *pdf,
                                             const char *diagrams, uint16_t port) {
    NSMutableArray<NSString *> *command = [@[@"/usr/bin/sandbox-exec"] mutableCopy];
    const char *paths[][2] = {
        {"HOST", host.fileSystemRepresentation}, {"PROFILE", profile}, {"PDF", pdf},
        {"DIAGRAMS", diagrams},
    };
    for (size_t index = 0; index < sizeof(paths) / sizeof(paths[0]); index++) {
        if (!paths[index][1]) continue;
        NSString *parameter = resolved_parameter(paths[index][0], paths[index][1]);
        if (!parameter) return nil;
        [command addObjectsFromArray:@[@"-D", parameter]];
    }
    if (port) [command addObjectsFromArray:@[@"-D", [NSString stringWithFormat:@"PORT=%u", port]]];
    [command addObjectsFromArray:@[@"-p", @(hostPolicy), host]];
    return command;
}

static void close_pair(int fds[2]) {
    if (fds[0] >= 0) close(fds[0]);
    if (fds[1] >= 0) close(fds[1]);
}

static int make_pipe(int fds[2]) {
    if (pipe(fds) != 0) return errno;
    for (size_t end = 0; end < 2; end++) {
        int private = fcntl(fds[end], F_DUPFD_CLOEXEC, STDERR_FILENO + 1);
        if (private < 0) return errno;
        close(fds[end]);
        fds[end] = private;
    }
    return 0;
}

static int add_profile_directory(posix_spawn_file_actions_t *actions, int profile) {
    if (@available(macOS 26.0, *)) {
        return posix_spawn_file_actions_addfchdir(actions, profile);
    }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    return posix_spawn_file_actions_addfchdir_np(actions, profile);
#pragma clang diagnostic pop
}

typedef struct {
    char port[sizeof("CATE_PAGE_DIAL_PORT=") + 5];
    char token[sizeof("CATE_PAGE_DIAL_TOKEN=") + CATE_BROWSER_DIAL_TOKEN_BYTES * 2];
    char *entries[3];
} PageDialEnvironment;

static int dial_environment(xpc_object_t request, bool pageHost, PageDialEnvironment *environment) {
    xpc_object_t port = xpc_dictionary_get_value(request, "dial-port");
    xpc_object_t token = xpc_dictionary_get_value(request, "dial-token");
    if (!pageHost) return port || token ? EINVAL : 0;
    if (!port || xpc_get_type(port) != XPC_TYPE_UINT64 || !token ||
        xpc_get_type(token) != XPC_TYPE_DATA || xpc_data_get_length(token) != CATE_BROWSER_DIAL_TOKEN_BYTES) {
        return EINVAL;
    }
    uint64_t number = xpc_uint64_get_value(port);
    if (!number || number > UINT16_MAX) return EINVAL;
    const uint8_t *bytes = xpc_data_get_bytes_ptr(token);
    if (!bytes) return EINVAL;

    snprintf(environment->port, sizeof(environment->port), "CATE_PAGE_DIAL_PORT=%u", (unsigned)number);
    const char prefix[] = "CATE_PAGE_DIAL_TOKEN=";
    memcpy(environment->token, prefix, sizeof(prefix) - 1);
    char *hex = environment->token + sizeof(prefix) - 1;
    static const char digits[] = "0123456789abcdef";
    for (size_t index = 0; index < CATE_BROWSER_DIAL_TOKEN_BYTES; index++) {
        *hex++ = digits[bytes[index] >> 4];
        *hex++ = digits[bytes[index] & 15];
    }
    *hex = '\0';
    environment->entries[0] = environment->port;
    environment->entries[1] = environment->token;
    return 0;
}

static void erase_dial_token(PageDialEnvironment *environment) {
    volatile char *bytes = environment->token;
    for (size_t index = 0; index < sizeof(environment->token); index++) {
        bytes[index] = 0;
    }
}

static int launch_child(char *const arguments[], int profile, int childInput, int childOutput,
                        int childDiagnostics, mach_port_t endpoint, char *const environment[],
                        pid_t *child) {
    if (launchDisabled) return EIO;
    posix_spawn_file_actions_t actions;
    int result = posix_spawn_file_actions_init(&actions);
    if (result) return result;
    posix_spawnattr_t attributes;
    result = posix_spawnattr_init(&attributes);
    if (result) {
        posix_spawn_file_actions_destroy(&actions);
        return result;
    }
    result = posix_spawnattr_setflags(&attributes, POSIX_SPAWN_CLOEXEC_DEFAULT);
    if (!result) result = add_profile_directory(&actions, profile);
    if (!result) result = posix_spawn_file_actions_adddup2(&actions, childInput, STDIN_FILENO);
    if (!result) result = posix_spawn_file_actions_adddup2(&actions, childOutput, STDOUT_FILENO);
    if (!result) result = posix_spawn_file_actions_adddup2(&actions, childDiagnostics, STDERR_FILENO);
    mach_port_array_t ports = NULL;
    mach_msg_type_number_t count = 0;
    bool installed = false;
    if (!result && MACH_PORT_VALID(endpoint)) {
        if (mach_ports_lookup(mach_task_self(), &ports, &count) != KERN_SUCCESS) {
            result = EIO;
        } else if (count != MACH_PORTS_SLOTS_USED || ports[SERVICE_SLOT] != MACH_PORT_NULL) {
            result = EBUSY;
        } else {
            ports[SERVICE_SLOT] = endpoint;
            installed = mach_ports_register(mach_task_self(), ports, count) == KERN_SUCCESS;
            if (!installed) {
                ports[SERVICE_SLOT] = MACH_PORT_NULL;
                result = EIO;
            }
        }
    }
    if (!result) {
        pid_t spawned = 0;
        result = posix_spawn(&spawned, arguments[0], &actions, &attributes, arguments, environment);
        if (!result) *child = spawned;
    }
    if (installed) {
        ports[SERVICE_SLOT] = MACH_PORT_NULL;
        if (mach_ports_register(mach_task_self(), ports, count) != KERN_SUCCESS) {
            launchDisabled = true;
            result = EIO;
        }
    }
    if (ports) {
        for (mach_msg_type_number_t i = 0; i < count; i++) {
            if (MACH_PORT_VALID(ports[i])) mach_port_deallocate(mach_task_self(), ports[i]);
        }
        vm_deallocate(mach_task_self(), (vm_address_t)ports, sizeof(*ports) * count);
    }
    posix_spawnattr_destroy(&attributes);
    posix_spawn_file_actions_destroy(&actions);
    return result;
}

@interface BrowserSession : NSObject
- (instancetype)initWithPeer:(xpc_connection_t)peer;
- (void)receive:(xpc_object_t)message;
@end

@implementation BrowserSession {
    xpc_connection_t _peer;
    xpc_object_t _waiting;
    dispatch_source_t _exitSource;
    pid_t _pid;
    bool _started;
    bool _authenticated;
    bool _terminating;
    int _waitError;
    int _exitStatus;
}

- (instancetype)initWithPeer:(xpc_connection_t)peer {
    self = [super init];
    if (self) _peer = peer;
    return self;
}

- (void)send:(xpc_object_t)reply status:(int)status {
    if (!_peer || !reply) return;
    xpc_dictionary_set_uint64(reply, "status", status);
    xpc_connection_send_message(_peer, reply);
}

- (void)sendExit:(xpc_object_t)reply {
    int code = !_waitError && WIFEXITED(_exitStatus) ? WEXITSTATUS(_exitStatus) : -1;
    int signal = !_waitError && WIFSIGNALED(_exitStatus) ? WTERMSIG(_exitStatus) : 0;
    xpc_dictionary_set_int64(reply, "exit-code", code);
    xpc_dictionary_set_int64(reply, "signal", signal);
    [self send:reply status:_waitError];
}

- (void)reapIfExited {
    if (!_pid) return;
    pid_t observed;
    do {
        observed = waitpid(_pid, &_exitStatus, WNOHANG);
    } while (observed < 0 && errno == EINTR);
    if (!observed) return;
    _waitError = observed < 0 ? errno : 0;
    _pid = 0;
    dispatch_source_cancel(_exitSource);
    _exitSource = nil;
    if (_waiting) {
        [self sendExit:_waiting];
        _waiting = nil;
    }
    xpc_transaction_end();
}

- (int)requestTermination {
    if (!_pid || _terminating) return 0;
    if (kill(_pid, SIGTERM) != 0 && errno != ESRCH) return errno;
    _terminating = true;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC), launchQueue, ^{
        // An unreaped child still owns this PID.
        if (self->_pid) kill(self->_pid, SIGKILL);
    });
    return 0;
}

- (int)launch:(xpc_object_t)request reply:(xpc_object_t)reply {
    if (_started) return EALREADY;
    const char *profilePath = xpc_dictionary_get_string(request, "profile");
    const char *pdf = xpc_dictionary_get_string(request, "pdf-assets");
    const char *diagrams = xpc_dictionary_get_string(request, "diagram-assets");
    bool surfaceProbe = xpc_dictionary_get_bool(request, "surface-probe");
    if (!absolute_path(profilePath) || (pdf && !absolute_path(pdf))
            || (diagrams && !absolute_path(diagrams))) {
        return EINVAL;
    }
    int profile = private_profile(profilePath);
    if (profile < 0) return errno;
    mach_port_t endpoint = xpc_dictionary_copy_mach_send(request, "private-endpoint");
    int input[] = {-1, -1}, output[] = {-1, -1}, diagnostics[] = {-1, -1};
    int result = surfaceProbe && !MACH_PORT_VALID(endpoint) ? EINVAL : make_pipe(input);
    if (!result) result = make_pipe(output);
    if (!result) result = make_pipe(diagnostics);
    if (!result) {
        NSArray<NSString *> *confined = confined_command(
            browserHost, profilePath, pdf, diagrams,
            surfaceProbe ? (uint16_t)xpc_dictionary_get_uint64(request, "dial-port") : 0);
        char *arguments[24] = {NULL};
        size_t argc = 0;
        for (NSString *argument in confined) arguments[argc++] = (char *)argument.UTF8String;
        arguments[argc++] = "--profile";
        arguments[argc++] = (char *)profilePath;
        if (pdf) {
            arguments[argc++] = "--pdf-assets";
            arguments[argc++] = (char *)pdf;
        }
        if (diagrams) {
            arguments[argc++] = "--diagram-assets";
            arguments[argc++] = (char *)diagrams;
        }
        if (surfaceProbe) arguments[argc] = "--page-surfaces";
        PageDialEnvironment environment = {0};
        result = confined ? dial_environment(request, surfaceProbe, &environment) : ENOENT;
        if (!result) {
            result = launch_child(arguments, profile, input[0], output[1], diagnostics[1],
                                  endpoint, environment.entries, &_pid);
        }
        erase_dial_token(&environment);
    }
    if (MACH_PORT_VALID(endpoint)) mach_port_deallocate(mach_task_self(), endpoint);
    close(profile);
    if (_pid) {
        _started = true;
        xpc_transaction_begin();
        _exitSource = dispatch_source_create(DISPATCH_SOURCE_TYPE_PROC, _pid,
                                             DISPATCH_PROC_EXIT, launchQueue);
        dispatch_source_set_event_handler(_exitSource, ^{ [self reapIfExited]; });
        dispatch_activate(_exitSource);
        if (result) {
            [self requestTermination];
        } else {
            xpc_dictionary_set_uint64(reply, "host-pid", _pid);
            xpc_dictionary_set_fd(reply, "stdin", input[1]);
            xpc_dictionary_set_fd(reply, "stdout", output[0]);
            xpc_dictionary_set_fd(reply, "stderr", diagnostics[0]);
        }
        [self reapIfExited];
    }
    close_pair(input);
    close_pair(output);
    close_pair(diagnostics);
    return result;
}

- (void)receive:(xpc_object_t)message {
    if (!_peer) return;
    xpc_type_t type = xpc_get_type(message);
    if (type == XPC_TYPE_ERROR || (peerExecutable && type == XPC_TYPE_DICTIONARY
            && !cate_verify_adhoc_message(message, peerRequirement, peerExecutable))) {
        [self requestTermination];
        _waiting = nil;
        xpc_connection_cancel(_peer);
        _peer = nil;
        return;
    }
    if (type != XPC_TYPE_DICTIONARY) return;
    xpc_object_t reply = xpc_dictionary_create_reply(message);
    const char *op = xpc_dictionary_get_string(message, "op");
    if (!reply) return;
    if (peerExecutable && op && strcmp(op, "authenticate") == 0) {
        _authenticated = true;
        [self send:reply status:0];
    } else if (peerExecutable && !_authenticated) {
        [self send:reply status:EACCES];
    } else if (op && strcmp(op, "launch") == 0) {
        [self send:reply status:[self launch:message reply:reply]];
    } else if (op && strcmp(op, "terminate") == 0) {
        [self send:reply status:_started ? [self requestTermination] : ESRCH];
    } else if (op && strcmp(op, "wait") == 0 && _started) {
        if (!_pid) {
            [self sendExit:reply];
        } else if (_waiting) {
            [self send:reply status:EBUSY];
        } else {
            _waiting = reply;
        }
    } else {
        [self send:reply status:EINVAL];
    }
}
@end

static void accept_peer(xpc_connection_t peer) {
    if (xpc_connection_set_peer_code_signing_requirement(peer, peerRequirement.UTF8String) != 0) {
        xpc_connection_cancel(peer);
        return;
    }
    BrowserSession *session = [[BrowserSession alloc] initWithPeer:peer];
    xpc_connection_set_target_queue(peer, launchQueue);
    xpc_connection_set_event_handler(peer, ^(xpc_object_t message) { [session receive:message]; });
    xpc_connection_activate(peer);
}

int main(void) {
    @autoreleasepool {
        if (!configure()) {
            fputs("cate-browser-broker requires a signed Cate app or an admitted private development bundle\n", stderr);
            return EXIT_FAILURE;
        }
        launchQueue = dispatch_queue_create("com.cate.app.browser-broker.launch", DISPATCH_QUEUE_SERIAL);
        xpc_main(accept_peer);
    }
}
