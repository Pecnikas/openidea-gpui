#import "Greeter.h"

@implementation Greeter

- (NSString *)greet:(NSString *)name {
    NSString *text = [NSString stringWithFormat:@"Hello, %@!", name];
    return text;
}

@end
