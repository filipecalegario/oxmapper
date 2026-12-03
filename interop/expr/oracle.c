/* Differential test oracle: runs expressions through the C libmapper expression engine and prints
 * the result of every evaluation as one JSON object per case. The Rust tests compare oxmapper's
 * engine against the recorded output (see README.md in this directory).
 *
 * Input (stdin), one case per line, fields separated by tabs:
 *   name  expr  sources  destination  iterations  inputs
 * sources:     comma separated type+length, e.g. "f3,i1" (types i, f, d)
 * destination: type+length, e.g. "d2"
 * inputs:      input sets separated by ';', sources within a set by '|', elements by ','.
 *              Evaluation k uses set k % number_of_sets.
 *
 * The evaluation loop mirrors parse_and_eval() in libmapper/test/testparser.c, with deterministic
 * timestamps: evaluation k happens at NTP time BASE_SEC + k/4 s, and each source after the first
 * is one fractional unit later, as in testparser. */

#include "bitflags.h"
#include "expression.h"
#include "mpr_time.h"
#include "value.h"

#include <mapper/mapper.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MAX_SRC 3
#define MAX_LEN 16
#define MAX_VARS 16
#define MAX_SETS 16
#define BASE_SEC 3900000000u

static mpr_type parse_type(char c)
{
    switch (c) {
        case 'i': return MPR_INT32;
        case 'f': return MPR_FLT;
        default:  return MPR_DBL;
    }
}

static void print_num(mpr_type type, const void *p, int i)
{
    double d;
    switch (type) {
        case MPR_INT32: printf("%d", ((int*)p)[i]); return;
        case MPR_FLT:   d = ((float*)p)[i]; break;
        default:        d = ((double*)p)[i]; break;
    }
    if (isnan(d))
        printf("\"nan\"");
    else if (isinf(d))
        printf(d > 0 ? "\"inf\"" : "\"-inf\"");
    else if (MPR_FLT == type)
        printf("%.9g", d);
    else
        printf("%.17g", d);
}

static void print_json_str(const char *s)
{
    putchar('"');
    for (; *s; s++) {
        if (*s == '"' || *s == '\\')
            putchar('\\');
        putchar(*s);
    }
    putchar('"');
}

static mpr_time time_at(int k)
{
    mpr_time t;
    uint64_t frac = (uint64_t)(k % 4) << 30;
    t.sec = BASE_SEC + k / 4;
    t.frac = (uint32_t)frac;
    return t;
}

/* Fill a typed buffer from a comma separated list of numbers. */
static void parse_values(char *s, mpr_type type, int len, void *out)
{
    int i = 0;
    char *save = NULL, *tok = strtok_r(s, ",", &save);
    double last = 0;
    for (i = 0; i < len; i++) {
        if (tok) {
            last = strtod(tok, NULL);
            tok = strtok_r(NULL, ",", &save);
        }
        switch (type) {
            case MPR_INT32: ((int*)out)[i] = (int)last;      break;
            case MPR_FLT:   ((float*)out)[i] = (float)last;  break;
            default:        ((double*)out)[i] = last;        break;
        }
    }
}

static void run_case(char *line)
{
    char *fields[6], *save = NULL;
    int i, j, k, n = 0;
    for (char *f = strtok_r(line, "\t", &save); f && n < 6; f = strtok_r(NULL, "\t", &save))
        fields[n++] = f;
    if (n < 6)
        return;

    const char *name = fields[0], *str = fields[1];
    int iterations = atoi(fields[4]);

    mpr_type src_types[MAX_SRC], dst_type;
    unsigned int src_lens[MAX_SRC], dst_len;
    int num_src = 0;
    {
        char *s2 = NULL;
        for (char *f = strtok_r(fields[2], ",", &s2); f && num_src < MAX_SRC; f = strtok_r(NULL, ",", &s2)) {
            src_types[num_src] = parse_type(f[0]);
            src_lens[num_src] = atoi(f + 1);
            ++num_src;
        }
    }
    dst_type = parse_type(fields[3][0]);
    dst_len = atoi(fields[3] + 1);

    /* input sets */
    static union { int i[MAX_LEN]; float f[MAX_LEN]; double d[MAX_LEN]; } sets[MAX_SETS][MAX_SRC];
    int num_sets = 0;
    {
        char *s2 = NULL;
        for (char *set = strtok_r(fields[5], ";", &s2); set && num_sets < MAX_SETS; set = strtok_r(NULL, ";", &s2)) {
            char *s3 = NULL, *srcs[MAX_SRC];
            int ns = 0;
            for (char *src = strtok_r(set, "|", &s3); src && ns < MAX_SRC; src = strtok_r(NULL, "|", &s3))
                srcs[ns++] = src;
            for (i = 0; i < num_src; i++) {
                char empty[2] = "0";
                parse_values(i < ns ? srcs[i] : empty, src_types[i], src_lens[i], &sets[num_sets][i]);
            }
            ++num_sets;
        }
    }

    printf("{\"name\":");
    print_json_str(name);
    printf(",\"expr\":");
    print_json_str(str);

    mpr_expr e = mpr_expr_new_from_str(str, num_src, src_types, src_lens, 1, &dst_type, &dst_len);
    if (!e) {
        printf(",\"parsed\":false}\n");
        return;
    }
    if (mpr_expr_get_num_vars(e) > MAX_VARS) {
        printf(",\"parsed\":false,\"note\":\"too many variables\"}\n");
        mpr_expr_free(e);
        return;
    }
    printf(",\"parsed\":true");

    mpr_value inh[MAX_SRC], outh, user_vars[MAX_VARS], time_next;
    mpr_expr_eval_buffer buff = mpr_expr_new_eval_buffer(e);
    mpr_time time_in = time_at(0);

    for (i = 0; i < num_src; i++) {
        int mlen = mpr_expr_get_src_mlen(e, i);
        inh[i] = mpr_value_new(src_lens[i], src_types[i], mlen, 1);
        mpr_value_reset_inst(inh[i], 0, time_in);
    }
    {
        int mlen = mpr_expr_get_dst_mlen(e, 0);
        outh = mpr_value_new(dst_len, dst_type, mlen, 1);
        mpr_value_reset_inst(outh, 0, time_in);
        time_next = mpr_value_new(dst_len, dst_type, mlen, 1);
        mpr_value_reset_inst(time_next, 0, time_in);
    }
    printf(",\"vars\":[");
    for (i = 0; i < mpr_expr_get_num_vars(e); i++) {
        int vlen = mpr_expr_get_var_vlen(e, i);
        mpr_type type = mpr_expr_get_var_type(e, i);
        const char *vname = mpr_expr_get_var_name(e, i);
        user_vars[i] = mpr_value_new(vlen, type, 1, 1);
        mpr_value_reset_inst(user_vars[i], 0, time_in);
        mpr_value_incr_idx(user_vars[i], 0, time_in);
        printf("%s{\"name\":", i ? "," : "");
        print_json_str(vname ? vname : "");
        printf(",\"type\":\"%c\",\"len\":%d}", type, vlen);
    }
    printf("],\"steps\":[");

    for (k = 0; k < iterations; k++) {
        time_in = time_at(k);
        for (j = 0; j < num_src; j++) {
            mpr_value_set_next(inh[j], 0, &sets[k % num_sets][j], time_in);
            ++time_in.frac;
        }
        int status = mpr_expr_eval(e, buff, inh, user_vars, outh, &time_in, time_next, 0);
        printf("%s{\"status\":%d", k ? "," : "", status);
        void *v = mpr_value_get_value(outh, 0, 0);
        if (v) {
            mpr_bitflags known = mpr_value_get_elements_known(outh, 0);
            printf(",\"value\":[");
            for (i = 0; i < (int)dst_len; i++) {
                if (i)
                    putchar(',');
                if (mpr_bitflags_get(known, i))
                    print_num(dst_type, v, i);
                else
                    printf("null");
            }
            putchar(']');
            mpr_time t = mpr_value_get_time(outh, 0, 0);
            printf(",\"time\":[%u,%u]", t.sec, t.frac);
        }
        putchar('}');
    }
    printf("]}\n");

    for (i = 0; i < num_src; i++)
        mpr_value_free(inh[i]);
    for (i = 0; i < mpr_expr_get_num_vars(e); i++)
        mpr_value_free(user_vars[i]);
    mpr_value_free(outh);
    mpr_value_free(time_next);
    mpr_expr_free_eval_buffer(buff);
    mpr_expr_free(e);
}

int main(void)
{
    static char line[8192];
    while (fgets(line, sizeof(line), stdin)) {
        size_t len = strlen(line);
        if (len && line[len - 1] == '\n')
            line[--len] = 0;
        if (!len || line[0] == '#')
            continue;
        run_case(line);
        fflush(stdout);
    }
    return 0;
}
