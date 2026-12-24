ARG BASE=3.13-alpine
FROM python:${BASE}
WORKDIR /srv
ARG EDITION=local
COPY . .
RUN test ! -e ignored.txt && printf '%s' "$EDITION" > edition.txt
ENV PYTHONDONTWRITEBYTECODE=1
EXPOSE 8000
CMD ["python", "-u", "server.py"]
