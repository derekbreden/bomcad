import Foundation

public enum BomcadAPIError: LocalizedError, Equatable, Sendable {
    case invalidEndpoint(String)
    case crossOriginRedirectBlocked(String)
    case authenticationRequired(String)
    case permissionDenied(String)
    case notFound(String)
    case serverError(statusCode: Int, message: String)
    case unexpectedHTMLResponse(statusCode: Int)
    case decodingFailed(String)
    case networkFailure(String)

    public var errorDescription: String? {
        switch self {
        case .invalidEndpoint(let path):
            return "Invalid server endpoint '\(path)'."
        case .crossOriginRedirectBlocked(let host):
            return "Blocked cross-origin redirect to '\(host)'."
        case .authenticationRequired(let message):
            return message.isEmpty ? "Sign in on your Bomcad server to continue." : message
        case .permissionDenied(let message):
            return message.isEmpty ? "Your account does not have permission for this view." : message
        case .notFound(let message):
            return message.isEmpty ? "The requested item was not found on this server." : message
        case .serverError(let statusCode, let message):
            return message.isEmpty ? "Server returned HTTP \(statusCode)." : message
        case .unexpectedHTMLResponse(let statusCode):
            return "Server returned an HTML page (HTTP \(statusCode)) instead of JSON. Sign in on the server if authentication is required."
        case .decodingFailed(let detail):
            return "Could not read the server response: \(detail)"
        case .networkFailure(let detail):
            return "Could not reach the server: \(detail)"
        }
    }

    public var requiresSignIn: Bool {
        switch self {
        case .authenticationRequired, .unexpectedHTMLResponse:
            return true
        default:
            return false
        }
    }

    public var isPermissionDenied: Bool {
        if case .permissionDenied = self { return true }
        return false
    }

    public var isNotFound: Bool {
        if case .notFound = self { return true }
        return false
    }

    public var statusCode: Int? {
        switch self {
        case .authenticationRequired:
            return 401
        case .permissionDenied:
            return 403
        case .notFound:
            return 404
        case .serverError(let statusCode, _), .unexpectedHTMLResponse(let statusCode):
            return statusCode
        case .invalidEndpoint, .crossOriginRedirectBlocked, .decodingFailed, .networkFailure:
            return nil
        }
    }

    public var isVersionConflict: Bool {
        statusCode == 409
    }

    public var isIntegrityFailure: Bool {
        statusCode == 422
    }
}
