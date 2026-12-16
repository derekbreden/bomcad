// Linked only into the local study build. All input stays in this window.
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>

static WKWebView *webView(NSView *node) {
    if ([node isKindOfClass:WKWebView.class]) return (WKWebView *)node;
    for (NSView *child in node.subviews) {
        WKWebView *found = webView(child);
        if (found) return found;
    }
    return nil;
}

static void reply(NSString *line) {
    printf("screen %s\n", line.UTF8String);
    fflush(stdout);
}

static void snapshot(WKWebView *web) {
    WKSnapshotConfiguration *options = [WKSnapshotConfiguration new];
    options.afterScreenUpdates = NO;
    [web takeSnapshotWithConfiguration:options completionHandler:^(NSImage *image, NSError *error) {
        if (!image) { reply(@"unavailable"); return; }
        NSSize size = web.bounds.size;
        NSBitmapImageRep *rep = [[NSBitmapImageRep alloc]
            initWithBitmapDataPlanes:NULL pixelsWide:size.width pixelsHigh:size.height
            bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO
            colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
        [NSGraphicsContext saveGraphicsState];
        [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithBitmapImageRep:rep]];
        [image drawInRect:NSMakeRect(0, 0, size.width, size.height)];
        [NSGraphicsContext restoreGraphicsState];
        uint32_t *pixels = (uint32_t *)rep.bitmapData;
        NSInteger n = rep.bytesPerRow * rep.pixelsHigh / sizeof(uint32_t);
        NSInteger i = 1;
        while (i < n && pixels[i] == pixels[0]) i++;
        if (i == n) { reply(@"unavailable"); return; }
        NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        reply([png base64EncodedStringWithOptions:0]);
    }];
}

static void input(WKWebView *web, NSDictionary *step) {
    NSURL *url = [NSBundle.mainBundle URLForResource:@"input" withExtension:@"js"];
    NSString *script = [NSString stringWithContentsOfURL:url encoding:NSUTF8StringEncoding error:NULL];
    [web callAsyncJavaScript:script arguments:@{@"step":step} inFrame:nil
              inContentWorld:WKContentWorld.pageWorld completionHandler:^(id result, NSError *error) {
        reply(error ? @"unavailable" : (result ?: @"ok"));
    }];
}

static void handle(NSDictionary *step) {
    for (NSWindow *window in NSApp.windows) {
        WKWebView *web = webView(window.contentView);
        if (!web) continue;
        if (step[@"look"]) snapshot(web);
        else input(web, step);
        return;
    }
    reply(@"unavailable");
}

__attribute__((constructor))
static void start(void) {
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        char *line = NULL;
        size_t capacity = 0;
        while (getline(&line, &capacity, stdin) > 0) {
            @autoreleasepool {
                NSData *data = [NSData dataWithBytes:line length:strlen(line)];
                NSDictionary *step = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
                dispatch_async(dispatch_get_main_queue(), ^{ handle(step); });
            }
        }
        free(line);
        dispatch_async(dispatch_get_main_queue(), ^{ [NSApp terminate:nil]; });
    });
}
