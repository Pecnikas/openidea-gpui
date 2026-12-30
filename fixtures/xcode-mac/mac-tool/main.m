#import <Foundation/Foundation.h>

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        int count = argc - 1;
        printf("%d arguments\n", count);
        for (int i = 1; i < argc; i++) {
            printf("  %s\n", argv[i]);
        }
        NSString *greeting = NSProcessInfo.processInfo.environment[@"GREETING"];
        printf("GREETING: %s\n", greeting.UTF8String ?: "none");
        if (count > 0 && strcmp(argv[1], "--wait") == 0) {
            printf("waiting for Stop\n");
            [NSThread sleepForTimeInterval:600];
        }
    }
    return 3;
}
