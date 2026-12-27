-- spec: SITE#attachments
-- The `http2` protocol is gone: it promised cleartext HTTP/2 to the target
-- and never sent it, so its attachments become the `http` ones they acted as.
-- Where a port has both, the older holds it.
DELETE FROM site_ingress_attachments
 WHERE protocol IN ('http', 'http2')
   AND EXISTS (
       SELECT 1 FROM site_ingress_attachments AS other
        WHERE other.site_ingress = site_ingress_attachments.site_ingress
          AND other.port = site_ingress_attachments.port
          AND other.protocol IN ('http', 'http2')
          AND other.protocol <> site_ingress_attachments.protocol
          AND (other.created_at < site_ingress_attachments.created_at
               OR (other.created_at = site_ingress_attachments.created_at
                   AND other.protocol = 'http'))
   );

UPDATE site_ingress_attachments SET protocol = 'http' WHERE protocol = 'http2';
