// Fixed offline protocol. Input is a batch of [query, candidate, ...] rows.
// Output is cosine similarities only. Never emit text, identifiers or vectors.
#import <NaturalLanguage/NaturalLanguage.h>
#import <math.h>

int main(void) {
    @autoreleasepool {
        NLEmbedding *model = [NLEmbedding sentenceEmbeddingForLanguage:NLLanguageEnglish revision:1];
        if (!model || model.dimension != 512) return 1;
        NSMutableData *input = [NSMutableData data];
        while (true) {
            NSData *chunk = [NSFileHandle.fileHandleWithStandardInput readDataOfLength:65536];
            if (!chunk.length) break;
            if (input.length + chunk.length > 4194304) return 2;
            [input appendData:chunk];
        }
        NSArray *batch = [NSJSONSerialization JSONObjectWithData:input options:0 error:nil];
        if (![batch isKindOfClass:NSArray.class] || batch.count > 256) return 2;
        NSMutableArray *result = [NSMutableArray array];
        // Repeated lines across adjacent replies and controls stay in memory only.
        NSMutableDictionary<NSString *, NSData *> *vectors = [NSMutableDictionary dictionary];
        NSUInteger remaining = 4096;
        for (NSArray *row in batch) {
            @autoreleasepool {
                if (![row isKindOfClass:NSArray.class] || row.count < 2 || row.count > remaining) return 2;
                remaining -= row.count;
                NSMutableArray *scores = [NSMutableArray array];
                float query[512], candidate[512];
                for (NSUInteger i = 0; i < row.count; i++) {
                    NSString *text = row[i];
                    if (![text isKindOfClass:NSString.class] || text.length > 2048) return 2;
                    float *buffer = i ? candidate : query;
                    NSData *cached = vectors[text];
                    if (cached) {
                        [cached getBytes:buffer length:sizeof(query)];
                    } else {
                        if (![model getVector:buffer forString:text]) { [scores removeAllObjects]; break; }
                        vectors[text] = [NSData dataWithBytes:buffer length:sizeof(query)];
                    }
                    if (!i) continue;
                    double dot = 0, q = 0, c = 0;
                    for (int j = 0; j < 512; j++) {
                        dot += query[j] * candidate[j];
                        q += query[j] * query[j];
                        c += candidate[j] * candidate[j];
                    }
                    if (!(q*c > 0) || !isfinite(dot)) { [scores removeAllObjects]; break; }
                    [scores addObject:@(dot / sqrt(q*c))];
                }
                [result addObject:scores];
            }
        }
        NSData *data = [NSJSONSerialization dataWithJSONObject:result options:0 error:nil];
        if (!data) return 3;
        [NSFileHandle.fileHandleWithStandardOutput writeData:data];
    }
    return 0;
}
