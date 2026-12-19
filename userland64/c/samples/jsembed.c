/* JSEMBED.EXE: a C program that runs JavaScript with JSENGINE.DLL
 * (docs/JAVASCRIPT.md). Scripts get one function of this program and
 * nothing else: no files, no DLLs. */

#include <jsengine.h>
#include <stdio.h>
#include <string.h>

/* shout(text): the text in capitals. */
static JSVAL shout(HJS js, JSVAL self, ULONG argc, PCJSVAL argv, PVOID user) {
    char text[200];
    (*(int *)user)++;
    if (argc < 1 || JsTypeOf(js, argv[0]) != JST_STRING) {
        JsThrow(js, "shout needs a string");
        return 0;
    }
    JsToString(js, argv[0], text, sizeof text, NULL);
    for (char *p = text; *p; p++)
        if (*p >= 'a' && *p <= 'z')
            *p -= 32;
    return JsString(js, text, strlen(text));
}

static int run(HJS js, const char *source) {
    char text[200];
    JSVAL v;
    if (JsEval(js, source, strlen(source), "jsembed", 0, &v)) {
        printf("error: %s\n", JsError(js));
        return 1;
    }
    JsToString(js, v, text, sizeof text, NULL);
    printf("%s\n", text);
    JsFree(js, v);
    return 0;
}

int main(void) {
    HJS js;
    int calls = 0;
    APIRET rc = JsCreate(0, &js);
    if (rc) {
        printf("JsCreate: error %u\n", rc);
        return 1;
    }
    JSVAL global = JsGlobal(js), f = JsFunction(js, "shout", shout, &calls);
    JsSet(js, global, "shout", f);
    JsFree(js, f);
    JsFree(js, global);

    run(js, "['an', 'engine', 'in', 'C'].map(shout).join(' ')");
    run(js, "shout(42)");
    run(js, "typeof print + ' ' + typeof readFile");
    printf("%d calls\n", calls);
    return JsDestroy(js);
}
