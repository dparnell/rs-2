/* BIG32, BIG64: a program with sections of more than 4 MB (code, data
   with addresses in it), which the kernel reads when it places them. */
#include <windows.h>
#include <stdio.h>

__asm__(".text\n.globl _far_code\n.globl far_code\n"
        "_big_pad: .fill 5*1024*1024, 1, 0x90\n"
        ".p2align 4\n_far_code: far_code: movl $0x1234567, %eax\n ret\n");
extern int far_code(void);

static int target = 77;
struct part { unsigned pad[1023]; int *p; };
#define P { { 0x5a5a5a5a }, &target }
#define P4 P, P, P, P
#define P16 P4, P4, P4, P4
#define P64 P16, P16, P16, P16
#define P256 P64, P64, P64, P64
static struct part big[1280] = { P256, P256, P256, P256, P256 };

int main(void)
{
    int fails = 0, i;
    if (far_code() != 0x1234567)
        printf("big FAILED: code\n"), fails++;
    for (i = 0; i < 1280; i++)
        if (big[i].pad[0] != 0x5a5a5a5a || big[i].p != &target || *big[i].p != 77) {
            printf("big FAILED: data of page %d\n", i), fails++;
            break;
        }
    /* The section table says where the data is in the file. */
    {
        char *base = (char *)GetModuleHandleA(0);
        IMAGE_NT_HEADERS *nt = (IMAGE_NT_HEADERS *)(base + ((IMAGE_DOS_HEADER *)base)->e_lfanew);
        IMAGE_SECTION_HEADER *s = IMAGE_FIRST_SECTION(nt);
        for (i = 0; i < nt->FileHeader.NumberOfSections; i++)
            if (!(s[i].Characteristics & IMAGE_SCN_CNT_UNINITIALIZED_DATA) && (!s[i].SizeOfRawData || !s[i].PointerToRawData)) {
                printf("big FAILED: the header of section %d\n", i), fails++;
                break;
            }
    }
    printf("big done: %d failure(s) in 3 checks\n", fails);
    return fails;
}
