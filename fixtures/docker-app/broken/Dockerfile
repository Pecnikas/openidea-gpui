FROM alpine AS biuld
RUM echo hello
RUN apt-get install curl
COPY --form=build a /a
COPY missing.txt ignored.txt /x/
COPY --from=build /a /b
EXPOSE 99999
CMD echo $NAME
