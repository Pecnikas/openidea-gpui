#include "checksum.h"

int checksum(const char *text) {
    int sum = 0;
    for (; *text; text++) {
        sum += *text;
    }
    return sum;
}
