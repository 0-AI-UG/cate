#include "client.h"
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void require(bool condition, const char *message) {
    if (!condition) {
        fprintf(stderr, "%s\n", message);
        exit(EXIT_FAILURE);
    }
}

static void read_exact(int fd, void *buffer, size_t length) {
    uint8_t *bytes = buffer;
    while (length) {
        struct pollfd ready = {.fd = fd, .events = POLLIN};
        require(poll(&ready, 1, 5000) == 1, "timed out on private browser pipe");
        ssize_t count = read(fd, bytes, length);
        require(count > 0, "private browser pipe closed before the expected record");
        bytes += count;
        length -= (size_t)count;
    }
}

static void write_exact(int fd, const void *buffer, size_t length) {
    const uint8_t *bytes = buffer;
    while (length) {
        ssize_t count = write(fd, bytes, length);
        require(count > 0, "could not write private browser record");
        bytes += count;
        length -= (size_t)count;
    }
}

#ifdef CATE_BROKER_OWNED_HOST
#include <mach/mach.h>
#include <sys/stat.h>

int main(int argc, char **argv) {
    require(argc == 4 && strcmp(argv[1], "--profile") == 0 && argv[2][0] == '/'
            && strcmp(argv[3], "--page-surfaces") == 0, "bad routed fixture arguments");
    struct stat directory, working;
    require(stat(argv[2], &directory) == 0 && stat(".", &working) == 0
            && directory.st_dev == working.st_dev && directory.st_ino == working.st_ino,
            "host did not enter the exact private profile");
    const char *port = getenv("CATE_PAGE_DIAL_PORT");
    const char *token = getenv("CATE_PAGE_DIAL_TOKEN");
    require(port && strcmp(port, "49153") == 0 && token && strcmp(token,
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f") == 0,
            "wrong fixture dial endpoint");
    mach_port_array_t ports = NULL;
    mach_msg_type_number_t count = 0;
    require(mach_ports_lookup(mach_task_self(), &ports, &count) == KERN_SUCCESS
            && count == MACH_PORTS_SLOTS_USED && MACH_PORT_VALID(ports[SERVICE_SLOT]),
            "routed host did not inherit its private Mach endpoint");
    for (mach_msg_type_number_t index = 0; index < count; index++) {
        if (MACH_PORT_VALID(ports[index])) mach_port_deallocate(mach_task_self(), ports[index]);
    }
    vm_deallocate(mach_task_self(), (vm_address_t)ports, count * sizeof(*ports));

    uint8_t opening[40];
    read_exact(STDIN_FILENO, opening, sizeof(opening));
    require(memcmp(opening, "CATEB\0\x04H", 8) == 0, "invalid host bootstrap");
    opening[7] = 'A';
    write_exact(STDOUT_FILENO, opening, sizeof(opening));
    pid_t pid = getpid();
    write_exact(STDERR_FILENO, "host diagnostics\n", 17);
    write_exact(STDOUT_FILENO, &pid, sizeof(pid));
    uint8_t extra;
    require(read(STDIN_FILENO, &extra, 1) == 0, "expected EOF after witness exchange");
    return EXIT_SUCCESS;
}

#else
#import <Foundation/Foundation.h>

typedef struct {
    dispatch_semaphore_t ready;
    int status;
    CateBrowserLaunch launch;
} Launch;

typedef struct {
    dispatch_semaphore_t ready;
    int status;
    CateBrowserExit exit_status;
} Exit;

static void launched(void *context, int error, CateBrowserLaunch launch) {
    Launch *result = context;
    result->status = error;
    result->launch = launch;
    dispatch_semaphore_signal(result->ready);
}

static void exited(void *context, int error, CateBrowserExit exit_status) {
    Exit *result = context;
    result->status = error;
    result->exit_status = exit_status;
    dispatch_semaphore_signal(result->ready);
}

static void wait_for_callback(dispatch_semaphore_t ready) {
    require(dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, 8 * NSEC_PER_SEC)) == 0,
            "timed out waiting for the production browser broker callback");
}

static void exercise_launch(CateBrowserBrokerClient *client, const char *profile) {
    uint8_t token[CATE_BROWSER_DIAL_TOKEN_BYTES];
    for (size_t index = 0; index < sizeof(token); index++) token[index] = (uint8_t)index;
    Launch reply = {.ready = dispatch_semaphore_create(0)};
    cate_browser_broker_launch(client, profile, NULL, NULL, true, 49153, token, launched, &reply);
    wait_for_callback(reply.ready);
    if (reply.status) fprintf(stderr, "production launch reply: %d (%s)\n",
                              reply.status, strerror(reply.status));
    require(reply.status == 0 && reply.launch.pid > 0, "production broker refused routed launch");
    require(fcntl(reply.launch.input_fd, F_GETFD) == FD_CLOEXEC
            && fcntl(reply.launch.output_fd, F_GETFD) == FD_CLOEXEC
            && fcntl(reply.launch.diagnostics_fd, F_GETFD) == FD_CLOEXEC,
            "broker did not return close-on-exec pipes");
    uint8_t opening[40] = {'C', 'A', 'T', 'E', 'B', 0, 4, 'H'};
    arc4random_buf(opening + 8, sizeof(opening) - 8);
    write_exact(reply.launch.input_fd, opening, sizeof(opening));
    uint8_t accepted[sizeof(opening)];
    read_exact(reply.launch.output_fd, accepted, sizeof(accepted));
    opening[7] = 'A';
    require(memcmp(opening, accepted, sizeof(opening)) == 0, "host did not echo the exact nonce");
    pid_t pid;
    read_exact(reply.launch.output_fd, &pid, sizeof(pid));
    require(pid == reply.launch.pid, "broker PID did not match the owned host");
    char diagnostics[17];
    read_exact(reply.launch.diagnostics_fd, diagnostics, sizeof(diagnostics));
    require(memcmp(diagnostics, "host diagnostics\n", sizeof(diagnostics)) == 0,
            "host error output did not reach the diagnostics pipe");
    close(reply.launch.input_fd);
    close(reply.launch.output_fd);
    close(reply.launch.diagnostics_fd);
    Exit status = {.ready = dispatch_semaphore_create(0)};
    cate_browser_broker_wait(client, exited, &status);
    wait_for_callback(status.ready);
    require(status.status == 0 && status.exit_status.exit_code == 0 && status.exit_status.signal == 0,
            "broker did not reap the exact host after closing its pipe");
}

int main(int argc, char **argv) {
    @autoreleasepool {
        require(argc == 2, "pass a fixture profile or --denied");
        CateBrowserBrokerClient *client = NULL;
        int created = cate_browser_broker_client_create(&client);
        if (strcmp(argv[1], "--denied") == 0) {
            require(created == EACCES && !client, "unauthorized client obtained the broker port");
            puts("Production browser client rejected the unauthorized bundle.");
        } else {
            if (created) fprintf(stderr, "production client creation: %d (%s)\n", created, strerror(created));
            require(created == 0 && client, "production client declined its development bundle");
            exercise_launch(client, argv[1]);
            cate_browser_broker_client_destroy(client);
            puts("Production ad-hoc XPC authenticated the development peers and reaped the exact nonce-bound routed host.");
        }
        return EXIT_SUCCESS;
    }
}
#endif
