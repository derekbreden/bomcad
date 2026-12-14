#import <CoreGraphics/CoreGraphics.h>
#import <CoreML/CoreML.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <PDFKit/PDFKit.h>
#import <Vision/Vision.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    NSUInteger textIndex;
    double cx;
    double cy;
    double minX;
    double maxX;
    double height;
    double deskewedY;
} BomcadOcrSpan;

static int compare_double_asc(const void *a, const void *b) {
    double da = *(const double *)a;
    double db = *(const double *)b;
    if (da < db) {
        return -1;
    }
    if (da > db) {
        return 1;
    }
    return 0;
}

static int compare_span_y_desc(const void *a, const void *b) {
    const BomcadOcrSpan *sa = (const BomcadOcrSpan *)a;
    const BomcadOcrSpan *sb = (const BomcadOcrSpan *)b;
    if (sa->deskewedY > sb->deskewedY) {
        return -1;
    }
    if (sa->deskewedY < sb->deskewedY) {
        return 1;
    }
    if (sa->minX < sb->minX) {
        return -1;
    }
    if (sa->minX > sb->minX) {
        return 1;
    }
    return 0;
}

static void flush_ocr_row(
    const BomcadOcrSpan *spans,
    size_t *rowIndices,
    size_t rowCount,
    NSArray<NSString *> *texts,
    NSMutableArray<NSString *> *lines
) {
    if (rowCount == 0) {
        return;
    }
    for (size_t i = 1; i < rowCount; i++) {
        size_t key = rowIndices[i];
        double keyX = spans[key].minX;
        size_t j = i;
        while (j > 0 && spans[rowIndices[j - 1]].minX > keyX) {
            rowIndices[j] = rowIndices[j - 1];
            j--;
        }
        rowIndices[j] = key;
    }
    NSMutableArray<NSString *> *parts = [NSMutableArray arrayWithCapacity:rowCount];
    for (size_t i = 0; i < rowCount; i++) {
        [parts addObject:texts[spans[rowIndices[i]].textIndex]];
    }
    [lines addObject:[parts componentsJoinedByString:@" "]];
}

static NSString *recognize_text_from_handler(VNImageRequestHandler *handler) {
    if (!handler) {
        return nil;
    }
    VNRecognizeTextRequest *request = [[VNRecognizeTextRequest alloc] init];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    request.revision = VNRecognizeTextRequestRevision2;
#pragma clang diagnostic pop
    request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
    request.usesLanguageCorrection = YES;
    if (@available(macOS 14.0, *)) {
        NSError *stageErr = nil;
        NSDictionary<VNComputeStage, NSArray<id<MLComputeDeviceProtocol>> *> *stages =
            [request supportedComputeStageDevicesAndReturnError:&stageErr];
        for (VNComputeStage stage in stages) {
            id<MLComputeDeviceProtocol> chosen = nil;
            for (id<MLComputeDeviceProtocol> dev in stages[stage]) {
                if ([dev isKindOfClass:[MLGPUComputeDevice class]]) {
                    chosen = dev;
                    break;
                }
            }
            if (!chosen) {
                for (id<MLComputeDeviceProtocol> dev in stages[stage]) {
                    if ([dev isKindOfClass:[MLCPUComputeDevice class]]) {
                        chosen = dev;
                        break;
                    }
                }
            }
            if (chosen) {
                [request setComputeDevice:chosen forComputeStage:stage];
            }
        }
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        request.usesCPUOnly = YES;
#pragma clang diagnostic pop
    }

    NSError *error = nil;
    BOOL ok = [handler performRequests:@[request] error:&error];
    if (!ok || request.results.count == 0) {
        return nil;
    }

    NSUInteger maxCount = request.results.count;
    NSMutableArray<NSString *> *texts = [NSMutableArray arrayWithCapacity:maxCount];
    BomcadOcrSpan *spans = (BomcadOcrSpan *)calloc(maxCount, sizeof(BomcadOcrSpan));
    double *slopes = (double *)calloc(maxCount, sizeof(double));
    double *heights = (double *)calloc(maxCount, sizeof(double));
    size_t *rowIndices = (size_t *)calloc(maxCount, sizeof(size_t));
    if (!spans || !slopes || !heights || !rowIndices) {
        free(spans);
        free(slopes);
        free(heights);
        free(rowIndices);
        return nil;
    }

    size_t spanCount = 0;
    size_t slopeCount = 0;
    NSCharacterSet *ws = [NSCharacterSet whitespaceAndNewlineCharacterSet];

    for (VNRecognizedTextObservation *obs in request.results) {
        NSArray<VNRecognizedText *> *candidates = [obs topCandidates:1];
        if (candidates.count == 0) {
            continue;
        }
        NSString *trimmed = [candidates[0].string stringByTrimmingCharactersInSet:ws];
        if (trimmed.length == 0) {
            continue;
        }

        CGPoint tl = obs.topLeft;
        CGPoint tr = obs.topRight;
        CGPoint bl = obs.bottomLeft;
        CGPoint br = obs.bottomRight;

        double cx = ((double)tl.x + (double)tr.x + (double)bl.x + (double)br.x) * 0.25;
        double cy = ((double)tl.y + (double)tr.y + (double)bl.y + (double)br.y) * 0.25;
        double minX = fmin(fmin((double)tl.x, (double)bl.x), fmin((double)tr.x, (double)br.x));
        double maxX = fmax(fmax((double)tl.x, (double)bl.x), fmax((double)tr.x, (double)br.x));
        double hLeft = hypot((double)tl.x - (double)bl.x, (double)tl.y - (double)bl.y);
        double hRight = hypot((double)tr.x - (double)br.x, (double)tr.y - (double)br.y);
        double boxH = 0.5 * (hLeft + hRight);
        if (boxH < 1e-6) {
            boxH = (double)obs.boundingBox.size.height;
        }

        // Estimate dominant document tilt from wide text spans so tilted 2-column rows align.
        double baseDx = (((double)br.x - (double)bl.x) + ((double)tr.x - (double)tl.x)) * 0.5;
        double baseDy = (((double)br.y - (double)bl.y) + ((double)tr.y - (double)tl.y)) * 0.5;
        if (baseDx > 0.04) {
            double slope = baseDy / baseDx;
            if (fabs(slope) <= 0.30) {
                slopes[slopeCount++] = slope;
            }
        }

        [texts addObject:trimmed];
        spans[spanCount].textIndex = (NSUInteger)spanCount;
        spans[spanCount].cx = cx;
        spans[spanCount].cy = cy;
        spans[spanCount].minX = minX;
        spans[spanCount].maxX = maxX;
        spans[spanCount].height = boxH;
        spans[spanCount].deskewedY = cy;
        heights[spanCount] = boxH;
        spanCount++;
    }

    if (spanCount == 0) {
        free(spans);
        free(slopes);
        free(heights);
        free(rowIndices);
        return nil;
    }

    double medianSlope = 0.0;
    if (slopeCount > 0) {
        qsort(slopes, slopeCount, sizeof(double), compare_double_asc);
        medianSlope = slopes[slopeCount / 2];
    }
    qsort(heights, spanCount, sizeof(double), compare_double_asc);
    double medianHeight = heights[spanCount / 2];

    for (size_t i = 0; i < spanCount; i++) {
        spans[i].deskewedY = spans[i].cy - medianSlope * (spans[i].cx - 0.5);
    }
    qsort(spans, spanCount, sizeof(BomcadOcrSpan), compare_span_y_desc);

    NSMutableArray<NSString *> *lines = [NSMutableArray arrayWithCapacity:spanCount];
    size_t rowCount = 0;
    double rowSumY = 0.0;
    double rowSumH = 0.0;

    for (size_t i = 0; i < spanCount; i++) {
        BomcadOcrSpan s = spans[i];
        if (rowCount == 0) {
            rowIndices[rowCount++] = i;
            rowSumY = s.deskewedY;
            rowSumH = s.height;
            continue;
        }

        double rowMeanY = rowSumY / (double)rowCount;
        double rowMeanH = rowSumH / (double)rowCount;
        BOOL overlapsX = NO;
        for (size_t k = 0; k < rowCount; k++) {
            BomcadOcrSpan existing = spans[rowIndices[k]];
            double overlap = fmin(existing.maxX, s.maxX) - fmax(existing.minX, s.minX);
            double minW = fmin(existing.maxX - existing.minX, s.maxX - s.minX);
            if (overlap > 0.0 && (minW <= 1e-6 || overlap > 0.20 * minW)) {
                overlapsX = YES;
                break;
            }
        }

        double pairH = fmin(rowMeanH, s.height);
        double tol = overlapsX
            ? fmax(0.004, fmin(0.030, pairH * 0.45))
            : fmax(0.012, fmin(0.050, fmax(medianHeight, pairH) * 0.80));

        if (fabs(s.deskewedY - rowMeanY) <= tol) {
            rowIndices[rowCount++] = i;
            rowSumY += s.deskewedY;
            rowSumH += s.height;
        } else {
            flush_ocr_row(spans, rowIndices, rowCount, texts, lines);
            rowCount = 0;
            rowIndices[rowCount++] = i;
            rowSumY = s.deskewedY;
            rowSumH = s.height;
        }
    }
    flush_ocr_row(spans, rowIndices, rowCount, texts, lines);

    free(spans);
    free(slopes);
    free(heights);
    free(rowIndices);

    if (lines.count == 0) {
        return nil;
    }
    return [lines componentsJoinedByString:@"\n"];
}

static NSUInteger count_non_whitespace(NSString *text) {
    if (!text || text.length == 0) {
        return 0;
    }
    NSCharacterSet *ws = [NSCharacterSet whitespaceAndNewlineCharacterSet];
    NSUInteger count = 0;
    NSUInteger len = text.length;
    for (NSUInteger i = 0; i < len; i++) {
        unichar c = [text characterAtIndex:i];
        if (![ws characterIsMember:c]) {
            count++;
        }
    }
    return count;
}

static char *copy_nsstring_utf8(NSString *str) {
    if (!str || str.length == 0) {
        return NULL;
    }
    const char *utf8 = [str UTF8String];
    if (!utf8 || utf8[0] == '\0') {
        return NULL;
    }
    return strdup(utf8);
}

char *bomcad_macos_ocr_image_bytes(const uint8_t *data, size_t len) {
    if (!data || len == 0) {
        return NULL;
    }
    @autoreleasepool {
        NSData *nsData = [NSData dataWithBytes:data length:len];
        if (!nsData) {
            return NULL;
        }
        // Validate that ImageIO can decode the image so non-image payloads return NULL cleanly.
        CGImageSourceRef src = CGImageSourceCreateWithData((__bridge CFDataRef)nsData, NULL);
        if (!src) {
            return NULL;
        }
        size_t imgCount = CGImageSourceGetCount(src);
        CFRelease(src);
        if (imgCount == 0) {
            return NULL;
        }

        // VNImageRequestHandler with NSData natively honors EXIF orientation & skewed phone photos.
        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithData:nsData
                                                                             options:@{}];
        NSString *recognized = recognize_text_from_handler(handler);
        return copy_nsstring_utf8(recognized);
    }
}

char *bomcad_macos_extract_pdf_bytes(const uint8_t *data, size_t len) {
    if (!data || len == 0) {
        return NULL;
    }
    @autoreleasepool {
        NSData *nsData = [NSData dataWithBytes:data length:len];
        if (!nsData) {
            return NULL;
        }
        PDFDocument *pdf = [[PDFDocument alloc] initWithData:nsData];
        if (!pdf) {
            return NULL;
        }
        NSUInteger pageCount = pdf.pageCount;
        if (pageCount > 12) {
            pageCount = 12;
        }
        NSMutableArray<NSString *> *pageOutputs = [NSMutableArray arrayWithCapacity:pageCount];

        for (NSUInteger i = 0; i < pageCount; i++) {
            PDFPage *page = [pdf pageAtIndex:i];
            if (!page) {
                continue;
            }
            NSString *selectable = page.string;
            if (count_non_whitespace(selectable) >= 20) {
                NSString *trimmed = [selectable
                    stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
                if (trimmed.length > 0) {
                    [pageOutputs addObject:trimmed];
                }
                continue;
            }

            // Scanned PDF page (<20 non-whitespace chars): rasterize at 200 DPI and run Apple Vision OCR.
            CGRect mediaBox = [page boundsForBox:kPDFDisplayBoxMediaBox];
            if (mediaBox.size.width <= 1.0 || mediaBox.size.height <= 1.0) {
                continue;
            }
            CGFloat scale = 200.0 / 72.0;
            CGFloat maxDim = fmax(mediaBox.size.width * scale, mediaBox.size.height * scale);
            if (maxDim > 4096.0) {
                scale *= (4096.0 / maxDim);
            }
            size_t width = (size_t)ceil(mediaBox.size.width * scale);
            size_t height = (size_t)ceil(mediaBox.size.height * scale);
            if (width == 0 || height == 0) {
                continue;
            }

            CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
            if (!cs) {
                continue;
            }
            CGContextRef ctx = CGBitmapContextCreate(
                NULL,
                width,
                height,
                8,
                width * 4,
                cs,
                (CGBitmapInfo)kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big
            );
            CGColorSpaceRelease(cs);
            if (!ctx) {
                continue;
            }

            CGContextSetRGBFillColor(ctx, 1.0, 1.0, 1.0, 1.0);
            CGContextFillRect(ctx, CGRectMake(0.0, 0.0, (CGFloat)width, (CGFloat)height));
            CGContextSaveGState(ctx);
            CGContextScaleCTM(ctx, scale, scale);
            CGContextTranslateCTM(ctx, -mediaBox.origin.x, -mediaBox.origin.y);
            [page drawWithBox:kPDFDisplayBoxMediaBox toContext:ctx];
            CGContextRestoreGState(ctx);

            CGImageRef cgImage = CGBitmapContextCreateImage(ctx);
            CGContextRelease(ctx);
            if (!cgImage) {
                continue;
            }

            VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:cgImage
                                                                                    options:@{}];
            NSString *ocrText = recognize_text_from_handler(handler);
            CGImageRelease(cgImage);

            if (ocrText.length > 0) {
                [pageOutputs addObject:ocrText];
            } else if (selectable.length > 0) {
                NSString *trimmed = [selectable
                    stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
                if (trimmed.length > 0) {
                    [pageOutputs addObject:trimmed];
                }
            }
        }

        if (pageOutputs.count == 0) {
            return NULL;
        }
        return copy_nsstring_utf8([pageOutputs componentsJoinedByString:@"\n\n"]);
    }
}

void bomcad_macos_ocr_free(char *ptr) {
    free(ptr);
}
