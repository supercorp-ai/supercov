#ifndef NUMBER_H
#define NUMBER_H

#ifdef __cplusplus
extern "C" {
#endif

int sign_of(int number);
int is_inside(int number, int low, int high);
int total_of(const int *numbers, int count);

#ifdef __cplusplus
}
#endif

#endif
