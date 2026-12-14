#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <PDFKit/PDFKit.h>
#import <Vision/Vision.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static NSString *recognize_text_from_handler(VNImageRequestHandler *handler) {
    if (!handler) {
        return nil;
    }
    VNRecognizeTextRequest *request = [[VNRecognizeTextRequest alloc] init];
    request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
    request.usesLanguageCorrection = YES;

    NSError *error = nil;
    BOOL ok = [handler performRequests:@[request] error:&error];
    if (!ok || request.results.count == 0) {
        return nil;
    }

    NSArray<VNRecognizedTextObservation *> *sorted = [request.results
        sortedArrayUsingComparator:^NSComparisonResult(
            VNRecognizedTextObservation *a,
            VNRecognizedTextObservation *b
        ) {
            CGFloat ay = a.boundingBox.origin.y + a.boundingBox.size.height * 0.5;
            CGFloat by = b.boundingBox.origin.y + b.boundingBox.size.height * 0.5;
            if (fabs(ay - by) > 0.015) {
                return ay > by ? NSOrderedAscending : NSOrderedDescending;
            }
            CGFloat ax = a.boundingBox.origin.x;
            CGFloat bx = b.boundingBox.origin.x;
            if (ax < bx) {
                return NSOrderedAscending;
            }
            if (ax > bx) {
                return NSOrderedDescending;
            }
            return NSOrderedSame;
        }];

    NSMutableArray<NSString *> *lines = [NSMutableArray arrayWithCapacity:sorted.count];
    for (VNRecognizedTextObservation *obs in sorted) {
        NSArray<VNRecognizedText *> *candidates = [obs topCandidates:1];
        if (candidates.count > 0) {
            NSString *line = [candidates[0].string
                stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
            if (line.length > 0) {
                [lines addObject:line];
            }
        }
    }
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
